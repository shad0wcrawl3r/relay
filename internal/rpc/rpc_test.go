package rpc

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"net"
	"testing"
	"time"
)

type fake struct{ started bool }

type Item struct {
	ID   string `json:"id"`
	Done bool   `json:"done"`
}

func (f *fake) ServiceStartup()      { f.started = true }
func (f *fake) Echo(s string) string { return s }
func (f *fake) Toggle(_ context.Context, it Item) (Item, error) {
	it.Done = !it.Done
	return it, nil
}
func (f *fake) Fail() error              { return errors.New("nope") }
func (f *fake) Boom() int                { panic("boom") }
func (f *fake) Three() (int, int, error) { return 0, 0, nil }
func (f *fake) Wait(ctx context.Context) error {
	<-ctx.Done()
	return ctx.Err()
}

type reply struct {
	ID     uint64          `json:"id"`
	Result json.RawMessage `json:"result"`
	Error  string          `json:"error"`
	Event  string          `json:"event"`
	Data   json.RawMessage `json:"data"`
}

func start(t *testing.T) (*Server, *json.Encoder, *bufio.Scanner, func()) {
	t.Helper()
	s := NewServer()
	s.Register("Fake", &fake{})
	a, b := net.Pipe()
	done := make(chan struct{})
	go func() { s.Serve(context.Background(), a); close(done) }()
	stop := func() {
		b.Close()
		select {
		case <-done:
		case <-time.After(2 * time.Second):
			t.Fatal("Serve didn't return after the connection closed")
		}
	}
	return s, json.NewEncoder(b), bufio.NewScanner(b), stop
}

func next(t *testing.T, sc *bufio.Scanner) reply {
	t.Helper()
	if !sc.Scan() {
		t.Fatalf("no reply: %v", sc.Err())
	}
	var r reply
	if err := json.Unmarshal(sc.Bytes(), &r); err != nil {
		t.Fatal(err)
	}
	return r
}

func TestMethodsSkipLifecycleAndUncallable(t *testing.T) {
	s := NewServer()
	s.Register("Fake", &fake{})
	got := s.Methods()
	want := []string{"Fake.Boom", "Fake.Echo", "Fake.Fail", "Fake.Toggle", "Fake.Wait"}
	if len(got) != len(want) {
		t.Fatalf("methods = %v, want %v", got, want)
	}
	for i := range want {
		if got[i] != want[i] {
			t.Fatalf("methods = %v, want %v", got, want)
		}
	}
}

func TestCalls(t *testing.T) {
	_, enc, sc, stop := start(t)
	defer stop()

	cases := []struct {
		method     string
		args       []any
		wantResult string
		wantErr    string
	}{
		{"Fake.Echo", []any{"hi"}, `"hi"`, ""},
		{"Fake.Toggle", []any{Item{ID: "a"}}, `{"id":"a","done":true}`, ""},
		{"Fake.Fail", nil, "", "nope"},
		{"Fake.Boom", nil, "", "Fake.Boom panicked: boom"},
		{"Fake.Echo", nil, "", "Fake.Echo: expected 1 arguments"},
		{"Fake.Echo", []any{"a", "b"}, "", "Fake.Echo: 1 extra arguments"},
		{"Fake.Echo", []any{3}, "", "Fake.Echo: argument 0: json: cannot unmarshal number into Go value of type string"},
		{"Fake.ServiceStartup", nil, "", `no method "Fake.ServiceStartup"`},
	}
	for i, c := range cases {
		args := c.args
		if args == nil {
			args = []any{}
		}
		if err := enc.Encode(map[string]any{"id": i + 1, "method": c.method, "args": args}); err != nil {
			t.Fatal(err)
		}
		r := next(t, sc)
		if r.ID != uint64(i+1) {
			t.Fatalf("%s: id %d, want %d", c.method, r.ID, i+1)
		}
		if string(r.Result) != c.wantResult || r.Error != c.wantErr {
			t.Errorf("%s: result %s error %q, want %s %q", c.method, r.Result, r.Error, c.wantResult, c.wantErr)
		}
	}
}

func TestSlowCallDoesNotBlockOthersAndEndsWithConnection(t *testing.T) {
	s, enc, sc, stop := start(t)
	enc.Encode(map[string]any{"id": 1, "method": "Fake.Wait", "args": []any{}})
	enc.Encode(map[string]any{"id": 2, "method": "Fake.Echo", "args": []any{"x"}})
	if r := next(t, sc); r.ID != 2 {
		t.Fatalf("got reply %d first; a waiting call held up the next one", r.ID)
	}
	// net.Pipe has no buffer: emit while this goroutine reads.
	go s.Emit("plane:snapshot", map[string]int{"n": 1})
	if r := next(t, sc); r.Event != "plane:snapshot" || string(r.Data) != `{"n":1}` {
		t.Fatalf("event = %+v", r)
	}
	// Closing the connection cancels Wait's context, so Serve returns.
	stop()
}

func TestEmitWithoutConnectionIsDropped(t *testing.T) {
	NewServer().Emit("x", 1) // must not panic or block
}
