// Package rpc connects Relay's Go services to the native (GPUI) UI.
//
// The UI starts relay-core with one end of a socketpair as fd 3, so the
// connection has no path or port and nothing else can reach it. Messages are
// JSON, one per line:
//
//	UI → core   {"id":1,"method":"PlaneService.Snapshot","args":[]}
//	core → UI   {"id":1,"result":{…}}   or   {"id":1,"error":"…"}
//	core → UI   {"event":"plane:snapshot","data":{…}}
//
// Methods are the services' exported methods, called by name as the Wails
// bindings were. A context.Context first parameter is supplied by the server
// and is cancelled when the connection closes. A trailing error result
// becomes "error"; the other result (at most one) becomes "result".
package rpc

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"reflect"
	"sort"
	"sync"
)

// MaxMessage bounds one request line.
const MaxMessage = 16 << 20

// Skipped are lifecycle methods the server calls itself, never the UI.
var Skipped = map[string]bool{"ServiceStartup": true, "ServiceShutdown": true, "ServiceName": true}

var (
	ctxType = reflect.TypeFor[context.Context]()
	errType = reflect.TypeFor[error]()
)

type Server struct {
	methods map[string]reflect.Value

	mu  sync.Mutex // guards out
	out *bufio.Writer
	w   io.Writer
}

func NewServer() *Server {
	return &Server{methods: map[string]reflect.Value{}}
}

// Register exposes svc's exported methods as "<name>.<Method>". Methods
// with more than two results, or two results whose last isn't an error,
// can't be called and are left out.
func (s *Server) Register(name string, svc any) {
	v := reflect.ValueOf(svc)
	t := v.Type()
	for i := range t.NumMethod() {
		m := t.Method(i)
		if Skipped[m.Name] || !callable(m.Type) {
			continue
		}
		s.methods[name+"."+m.Name] = v.Method(i)
	}
}

func callable(t reflect.Type) bool {
	switch t.NumOut() {
	case 0, 1:
		return true
	case 2:
		return t.Out(1) == errType
	}
	return false
}

// Methods lists the registered method names, sorted.
func (s *Server) Methods() []string {
	names := make([]string, 0, len(s.methods))
	for n := range s.methods {
		names = append(names, n)
	}
	sort.Strings(names)
	return names
}

type request struct {
	ID     uint64            `json:"id"`
	Method string            `json:"method"`
	Args   []json.RawMessage `json:"args"`
}

type response struct {
	ID     uint64 `json:"id"`
	Result any    `json:"result,omitempty"`
	Error  string `json:"error,omitempty"`
}

type event struct {
	Event string `json:"event"`
	Data  any    `json:"data,omitempty"`
}

// Emit sends an event. Before Serve starts, or after it ends, it's dropped.
func (s *Server) Emit(name string, data any) {
	s.send(event{Event: name, Data: data})
}

func (s *Server) send(msg any) {
	b, err := json.Marshal(msg)
	if err != nil {
		// A result that can't be encoded still answers its request.
		if r, ok := msg.(response); ok {
			b, _ = json.Marshal(response{ID: r.ID, Error: "encoding result: " + err.Error()})
		} else {
			return
		}
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.out == nil {
		return
	}
	s.out.Write(b)
	s.out.WriteByte('\n')
	s.out.Flush()
}

// Serve answers requests from conn until it closes or ctx ends. Each request
// runs in its own goroutine, so a slow call (a sign-in waiting on the
// browser) doesn't hold up the rest.
func (s *Server) Serve(ctx context.Context, conn io.ReadWriter) error {
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	s.mu.Lock()
	s.out = bufio.NewWriter(conn)
	s.mu.Unlock()
	defer func() {
		s.mu.Lock()
		s.out = nil
		s.mu.Unlock()
	}()

	var wg sync.WaitGroup
	// The connection is gone: cancel calls still running, then wait for them.
	defer func() {
		cancel()
		wg.Wait()
	}()
	sc := bufio.NewScanner(conn)
	sc.Buffer(make([]byte, 64<<10), MaxMessage)
	for sc.Scan() {
		var req request
		if err := json.Unmarshal(sc.Bytes(), &req); err != nil {
			s.send(response{Error: "bad request: " + err.Error()})
			continue
		}
		wg.Add(1)
		go func() {
			defer wg.Done()
			result, err := s.call(ctx, req)
			r := response{ID: req.ID, Result: result}
			if err != nil {
				r.Error = err.Error()
			}
			s.send(r)
		}()
	}
	if err := sc.Err(); err != nil && !errors.Is(err, io.EOF) {
		return err
	}
	return nil
}

func (s *Server) call(ctx context.Context, req request) (result any, err error) {
	m, ok := s.methods[req.Method]
	if !ok {
		return nil, fmt.Errorf("no method %q", req.Method)
	}
	defer func() {
		if p := recover(); p != nil {
			err = fmt.Errorf("%s panicked: %v", req.Method, p)
		}
	}()
	t := m.Type()
	in := make([]reflect.Value, 0, t.NumIn())
	args := req.Args
	for i := range t.NumIn() {
		pt := t.In(i)
		if i == 0 && pt == ctxType {
			in = append(in, reflect.ValueOf(ctx))
			continue
		}
		if t.IsVariadic() && i == t.NumIn()-1 {
			return nil, fmt.Errorf("%s: variadic methods aren't supported", req.Method)
		}
		if len(args) == 0 {
			return nil, fmt.Errorf("%s: expected %d arguments", req.Method, len(in)+1)
		}
		p := reflect.New(pt)
		if err := json.Unmarshal(args[0], p.Interface()); err != nil {
			return nil, fmt.Errorf("%s: argument %d: %w", req.Method, i, err)
		}
		in = append(in, p.Elem())
		args = args[1:]
	}
	if len(args) > 0 {
		return nil, fmt.Errorf("%s: %d extra arguments", req.Method, len(args))
	}
	out := m.Call(in)
	if n := len(out); n > 0 && t.Out(n-1) == errType {
		if e := out[n-1].Interface(); e != nil {
			err = e.(error)
		}
		out = out[:n-1]
	}
	if len(out) == 1 {
		result = out[0].Interface()
	}
	return result, err
}
