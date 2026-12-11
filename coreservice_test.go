package main

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"reflect"
	"regexp"
	"strings"
	"testing"

	"github.com/wailsapp/wails/v3/pkg/application"
)

// fakeSvc stands in for a hosted service.
type fakeSvc struct{ ran int }

func (f *fakeSvc) Echo(s string) (string, error) { f.ran++; return s, nil }
func (f *fakeSvc) Fail() error                   { f.ran++; return errors.New("boom") }
func (f *fakeSvc) Ctx(ctx context.Context) bool  { f.ran++; return ctx != nil }

type windowCtx struct{}

func fromWindow(id uint) context.Context {
	return context.WithValue(context.Background(), windowCtx{}, id)
}

func newTestCore(t *testing.T, windows ...uint) (*CoreService, *fakeSvc) {
	t.Helper()
	svc := &fakeSvc{}
	c, err := NewCoreService([]application.Service{application.NewService(svc)})
	if err != nil {
		t.Fatal(err)
	}
	c.windowOf = func(ctx context.Context) (uint, bool) {
		id, ok := ctx.Value(windowCtx{}).(uint)
		return id, ok
	}
	for _, w := range windows {
		c.arm(w)
	}
	return c, svc
}

func idOf(t *testing.T, c *CoreService, name string) uint32 {
	t.Helper()
	for id, m := range c.methods {
		if strings.HasSuffix(m.fqn, ".fakeSvc."+name) {
			return id
		}
	}
	t.Fatalf("no method %s", name)
	return 0
}

func args(vs ...any) []json.RawMessage {
	out := []json.RawMessage{}
	for _, v := range vs {
		b, _ := json.Marshal(v)
		out = append(out, b)
	}
	return out
}

// RT-1 and RT-2: no token, or a guessed one, runs nothing.
func TestCoreRefusesBadTokens(t *testing.T) {
	c, svc := newTestCore(t, 1)
	echo := idOf(t, c, "Echo")
	for _, tok := range []string{"", "guess", strings.Repeat("A", 43)} {
		if _, err := c.Call(fromWindow(1), tok, echo, args("x")); !errors.Is(err, ErrCoreToken) {
			t.Errorf("token %q: err = %v, want ErrCoreToken", tok, err)
		}
	}
	// A token that was minted but never handed out isn't valid either.
	c.mu.Lock()
	unissued := c.windows[1].token
	c.mu.Unlock()
	if _, err := c.Call(fromWindow(1), unissued, echo, args("x")); !errors.Is(err, ErrCoreToken) {
		t.Errorf("unissued token: err = %v, want ErrCoreToken", err)
	}
	if svc.ran != 0 {
		t.Fatalf("method ran %d times", svc.ran)
	}
}

// RT-5: the window's own token works, with arguments, context and errors
// handled as Wails handles them.
func TestCoreCallsWithToken(t *testing.T) {
	c, svc := newTestCore(t, 1)
	tok, err := c.Token(fromWindow(1))
	if err != nil {
		t.Fatal(err)
	}
	got, err := c.Call(fromWindow(1), tok, idOf(t, c, "Echo"), args("hi"))
	if err != nil || got != "hi" {
		t.Fatalf("Echo = %v, %v", got, err)
	}
	if _, err := c.Call(fromWindow(1), tok, idOf(t, c, "Fail"), nil); err == nil || err.Error() != "boom" {
		t.Fatalf("Fail err = %v, want the method's own error", err)
	}
	if got, err := c.Call(fromWindow(1), tok, idOf(t, c, "Ctx"), nil); err != nil || got != true {
		t.Fatalf("Ctx = %v, %v", got, err)
	}
	if _, err := c.Call(fromWindow(1), tok, idOf(t, c, "Echo"), nil); err == nil {
		t.Fatal("wrong argument count accepted")
	}
	if _, err := c.Call(fromWindow(1), tok, 12345, nil); err == nil {
		t.Fatal("unknown method accepted")
	}
	if svc.ran != 3 {
		t.Fatalf("ran = %d, want 3", svc.ran)
	}
}

// RT-6: a window's token goes once; RT-7: a window Go isn't watching gets none.
func TestCoreTokenGoesOnce(t *testing.T) {
	c, _ := newTestCore(t, 1, 2)
	if _, err := c.Token(fromWindow(1)); err != nil {
		t.Fatal(err)
	}
	if _, err := c.Token(fromWindow(1)); !errors.Is(err, ErrCoreToken) {
		t.Fatalf("second request: err = %v, want ErrCoreToken", err)
	}
	if _, err := c.Token(fromWindow(3)); !errors.Is(err, ErrCoreToken) {
		t.Fatalf("unknown window: err = %v, want ErrCoreToken", err)
	}
	if _, err := c.Token(context.Background()); !errors.Is(err, ErrCoreToken) {
		t.Fatalf("no window: err = %v, want ErrCoreToken", err)
	}
	// The guide's window has its own.
	if _, err := c.Token(fromWindow(2)); err != nil {
		t.Fatalf("second window: %v", err)
	}
}

// A page load replaces the token: the old page's stops working and the new
// page can ask once.
func TestCoreRearmOnPageLoad(t *testing.T) {
	c, _ := newTestCore(t, 1)
	old, _ := c.Token(fromWindow(1))
	c.arm(1)
	if _, err := c.Call(fromWindow(1), old, idOf(t, c, "Echo"), args("x")); !errors.Is(err, ErrCoreToken) {
		t.Fatalf("old token after reload: err = %v", err)
	}
	tok, err := c.Token(fromWindow(1))
	if err != nil || tok == old {
		t.Fatalf("new token = %q, %v", tok, err)
	}
	if _, err := c.Token(fromWindow(1)); !errors.Is(err, ErrCoreToken) {
		t.Fatal("token handed out twice after reload")
	}
}

// RT-3: only Core is bound. The hosted services reach Wails through
// Lifecycle wrappers, which bind no methods.
func TestOnlyCoreIsBound(t *testing.T) {
	wrapped := Lifecycle([]application.Service{application.NewService(&PlaneService{}), application.NewService(&TerminalService{})})
	for _, s := range wrapped {
		typ := reflect.TypeOf(s.Instance())
		for i := range typ.NumMethod() {
			if name := typ.Method(i).Name; !lifecycleMethods[name] {
				t.Errorf("%s binds %s", typ, name)
			}
		}
	}
	// Startup and shutdown still reach the service.
	if _, ok := any(&hosted{&TerminalService{}}).(interface{ ServiceShutdown() error }); !ok {
		t.Fatal("hosted lost ServiceShutdown")
	}
}

// Every method the generated bindings call is one Core hosts, under the same
// ID, so the frontend shim can send them through Core.Call unchanged.
func TestBindingIDsMatch(t *testing.T) {
	c, err := NewCoreService(hostedForTest())
	if err != nil {
		t.Fatal(err)
	}
	dir := filepath.Join("frontend", "bindings", "github.com", "shad0wcrawl3r", "relay")
	files, _ := filepath.Glob(filepath.Join(dir, "*service.ts"))
	if len(files) == 0 {
		t.Skip("no generated bindings")
	}
	re := regexp.MustCompile(`\$Call\.ByID\((\d+)`)
	n := 0
	for _, f := range files {
		if filepath.Base(f) == "coreservice.ts" {
			continue
		}
		b, err := os.ReadFile(f)
		if err != nil {
			t.Fatal(err)
		}
		for _, m := range re.FindAllStringSubmatch(string(b), -1) {
			var id uint32
			if err := json.Unmarshal([]byte(m[1]), &id); err != nil {
				t.Fatal(err)
			}
			if _, ok := c.methods[id]; !ok {
				t.Errorf("%s calls ID %s, which Core doesn't host", filepath.Base(f), m[1])
			}
			n++
		}
	}
	if n != len(c.methods) {
		t.Errorf("bindings call %d methods, Core hosts %d", n, len(c.methods))
	}
}

func init() {
	// In the app binary this package is "main", which is what Wails and the
	// binding generator hash; a test binary reports its import path.
	pkgPathOf = func(t reflect.Type) string {
		if p := t.PkgPath(); p != "github.com/shad0wcrawl3r/relay" {
			return p
		}
		return "main"
	}
}

// hostedForTest lists the same service types main hosts.
func hostedForTest() []application.Service {
	return []application.Service{
		application.NewService(&PlaneService{}),
		application.NewService(&PostService{}),
		application.NewService(&BufferService{}),
		application.NewService(&AIService{}),
		application.NewService(&ShipLogService{}),
		application.NewService(&LogService{}),
		application.NewService(&SettingsService{}),
		application.NewService(&TerminalService{}),
		application.NewService(&GuideService{}),
		application.NewService(&UpdateService{}),
	}
}
