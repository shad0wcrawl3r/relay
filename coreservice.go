package main

import (
	"context"
	"crypto/rand"
	"crypto/subtle"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"hash/fnv"
	"reflect"
	"runtime"
	"sync"

	"github.com/shad0wcrawl3r/relay/internal/logs"
	"github.com/wailsapp/wails/v3/pkg/application"
	"github.com/wailsapp/wails/v3/pkg/events"
)

// CoreService is the only service bound to the frontend (design/plugins.md
// §4). Wails lets any frame call a bound method, plugin iframes included, so
// the other services are not bound: the frontend reaches them through
// Call, which runs a method only with a valid per-launch token.
//
// Tokens are per window. Each window's goes once, to the first caller in
// it, and is replaced when the window loads a page: a reload or the setup
// guide's own window get one, and the main frame always asks before it
// creates any iframe. Tokens are kept in memory only.
type CoreService struct {
	methods map[uint32]coreMethod

	mu      sync.Mutex
	windows map[uint]*windowToken

	// windowOf finds the window a call came from (tests replace it).
	windowOf func(context.Context) (uint, bool)
}

type windowToken struct {
	token  string
	issued bool
}

// coreMethod is one method of a hosted service, as Wails would bind it.
type coreMethod struct {
	fqn        string
	fn         reflect.Value
	inputs     []reflect.Type // without the context
	ctx        bool
	isVariadic bool
}

// ErrCoreToken is what every refused call gets. The frontend renews its
// token once on this error (a reload replaced it) and retries.
var ErrCoreToken = errors.New("core: token refused")

var (
	ctxType   = reflect.TypeFor[context.Context]()
	errorType = reflect.TypeFor[error]()
	// Wails handles these itself and never binds them.
	lifecycleMethods = map[string]bool{"ServiceName": true, "ServiceStartup": true, "ServiceShutdown": true, "ServeHTTP": true}
)

// pkgPathOf is a type's package as Wails names it: "main" for Relay's own
// services in the app binary (a test binary reports the import path instead).
var pkgPathOf = func(t reflect.Type) string { return t.PkgPath() }

// NewCoreService hosts the given services. Their methods get the IDs Wails
// would give them, so the generated bindings call them unchanged.
func NewCoreService(services []application.Service) (*CoreService, error) {
	c := &CoreService{methods: map[uint32]coreMethod{}, windows: map[uint]*windowToken{}, windowOf: callerWindow}
	for _, s := range services {
		if err := c.host(s.Instance()); err != nil {
			return nil, err
		}
	}
	return c, nil
}

func (c *CoreService) host(svc any) error {
	v := reflect.ValueOf(svc)
	t := v.Type()
	if t.Kind() != reflect.Pointer || t.Elem().Name() == "" {
		return fmt.Errorf("core: %s is not a pointer to a named type", t)
	}
	for i := range t.NumMethod() {
		m := t.Method(i)
		if lifecycleMethods[m.Name] {
			continue
		}
		fqn := pkgPathOf(t.Elem()) + "." + t.Elem().Name() + "." + m.Name
		h := fnv.New32a()
		h.Write([]byte(fqn))
		id := h.Sum32()
		if prev, ok := c.methods[id]; ok {
			return fmt.Errorf("core: %s and %s have the same ID", fqn, prev.fqn)
		}
		fn := v.Method(i)
		ft := fn.Type()
		cm := coreMethod{fqn: fqn, fn: fn, isVariadic: ft.IsVariadic()}
		for j := range ft.NumIn() {
			if j == 0 && ft.In(0) == ctxType {
				cm.ctx = true
				continue
			}
			cm.inputs = append(cm.inputs, ft.In(j))
		}
		c.methods[id] = cm
	}
	return nil
}

// Lifecycle wraps the hosted services so Wails still runs their startup and
// shutdown without binding any of their methods.
func Lifecycle(services []application.Service) []application.Service {
	out := make([]application.Service, len(services))
	for i, s := range services {
		out[i] = application.NewServiceWithOptions(&hosted{s.Instance()}, application.ServiceOptions{Name: reflect.TypeOf(s.Instance()).Elem().Name()})
	}
	return out
}

// hosted has no exported methods besides the lifecycle ones, so Wails binds nothing.
type hosted struct{ svc any }

func (h *hosted) ServiceStartup(ctx context.Context, o application.ServiceOptions) error {
	if s, ok := h.svc.(interface {
		ServiceStartup(context.Context, application.ServiceOptions) error
	}); ok {
		return s.ServiceStartup(ctx, o)
	}
	return nil
}

func (h *hosted) ServiceShutdown() error {
	if s, ok := h.svc.(interface{ ServiceShutdown() error }); ok {
		return s.ServiceShutdown()
	}
	return nil
}

// watch gives a window a token and replaces it whenever the window loads a
// page. Call it for every window, before the window runs.
func (c *CoreService) watch(w application.Window) {
	id := w.ID()
	c.arm(id)
	for _, e := range pageLoadEvents() {
		w.OnWindowEvent(e, func(*application.WindowEvent) { c.arm(id) })
	}
	w.OnWindowEvent(events.Common.WindowClosing, func(*application.WindowEvent) {
		c.mu.Lock()
		delete(c.windows, id)
		c.mu.Unlock()
	})
}

// pageLoadEvents are native events (never ones a page can send) marking a
// new page in a window's main frame. macOS and Linux report the start of a
// load; Windows only its end, so a token issued during the load is replaced
// once and the frontend renews it on ErrCoreToken.
func pageLoadEvents() []events.WindowEventType {
	switch runtime.GOOS {
	case "darwin":
		return []events.WindowEventType{events.Mac.WebViewDidStartProvisionalNavigation}
	case "linux":
		return []events.WindowEventType{events.Linux.WindowLoadStarted}
	case "windows":
		return []events.WindowEventType{events.Windows.WebViewNavigationCompleted}
	}
	return nil
}

// arm replaces a window's token with a fresh one nobody has received.
func (c *CoreService) arm(window uint) {
	b := make([]byte, 32)
	if _, err := rand.Read(b); err != nil {
		panic(err) // crypto/rand doesn't fail on supported platforms
	}
	c.mu.Lock()
	c.windows[window] = &windowToken{token: base64.RawURLEncoding.EncodeToString(b)}
	c.mu.Unlock()
}

// Token returns the calling window's token the first time it's asked for
// since the window loaded its page, and refuses every later request.
func (c *CoreService) Token(ctx context.Context) (string, error) {
	id, ok := c.windowOf(ctx)
	c.mu.Lock()
	defer c.mu.Unlock()
	w := c.windows[id]
	if !ok || w == nil || w.issued {
		logs.For("core").Warn("token request refused")
		return "", ErrCoreToken
	}
	w.issued = true
	return w.token, nil
}

// Call runs a hosted method by its Wails ID if token is one a window has
// received. Arguments and results are handled as Wails handles them.
func (c *CoreService) Call(ctx context.Context, token string, method uint32, args []json.RawMessage) (any, error) {
	if !c.valid(token) {
		logs.For("core").Warn("call refused")
		return nil, ErrCoreToken
	}
	m, ok := c.methods[method]
	if !ok {
		return nil, fmt.Errorf("core: unknown method %d", method)
	}
	return m.call(ctx, args)
}

func (c *CoreService) valid(token string) bool {
	if token == "" {
		return false
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	for _, w := range c.windows {
		if w.issued && subtle.ConstantTimeCompare([]byte(w.token), []byte(token)) == 1 {
			return true
		}
	}
	return false
}

func (m coreMethod) call(ctx context.Context, args []json.RawMessage) (result any, err error) {
	defer func() {
		if e := recover(); e != nil {
			result, err = nil, fmt.Errorf("%s: panic: %v", m.fqn, e)
		}
	}()
	if len(args) != len(m.inputs) {
		return nil, fmt.Errorf("%s expects %d arguments, got %d", m.fqn, len(m.inputs), len(args))
	}
	in := make([]reflect.Value, 0, len(args)+1)
	if m.ctx {
		in = append(in, reflect.ValueOf(ctx))
	}
	for i, a := range args {
		v := reflect.New(m.inputs[i])
		if err := json.Unmarshal(a, v.Interface()); err != nil {
			return nil, fmt.Errorf("could not parse argument #%d: %w", i, err)
		}
		in = append(in, v.Elem())
	}
	var out []reflect.Value
	if m.isVariadic {
		out = m.fn.CallSlice(in)
	} else {
		out = m.fn.Call(in)
	}
	var values []any
	var errs []error
	for _, o := range out {
		if o.Type() == errorType {
			if !o.IsNil() {
				errs = append(errs, o.Interface().(error))
			}
			continue
		}
		values = append(values, o.Interface())
	}
	switch {
	case len(errs) == 1:
		return nil, errs[0]
	case len(errs) > 1:
		return nil, errors.Join(errs...)
	case len(values) == 1:
		return values[0], nil
	case len(values) > 1:
		return values, nil
	}
	return nil, nil
}

// callerWindow is the window Wails says a call came from.
func callerWindow(ctx context.Context) (uint, bool) {
	w, ok := ctx.Value(application.WindowKey).(application.Window)
	if !ok || w == nil {
		return 0, false
	}
	return w.ID(), true
}
