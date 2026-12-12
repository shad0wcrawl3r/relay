package plane

import (
	"context"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/shad0wcrawl3r/relay/internal/config"
	"github.com/shad0wcrawl3r/relay/internal/vault"
	"github.com/zalando/go-keyring"
)

// Background calls leave the reserve for calls the user is waiting on.
func TestBucketReserve(t *testing.T) {
	b := newBucket(4, 3, time.Hour)
	bg := Background(context.Background())
	if err := b.wait(bg); err != nil {
		t.Fatalf("first background call: %v", err)
	}
	ctx, cancel := context.WithTimeout(bg, 20*time.Millisecond)
	defer cancel()
	if err := b.wait(ctx); !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("background call took the reserve: %v", err)
	}
	for i := range 3 {
		ctx, cancel := context.WithTimeout(context.Background(), 20*time.Millisecond)
		err := b.wait(ctx)
		cancel()
		if err != nil {
			t.Fatalf("user call %d waited: %v", i, err)
		}
	}
}

// After a 429 nobody sends until the pause is over.
func TestBucketPause(t *testing.T) {
	b := newBucket(10, 0, time.Millisecond)
	b.pause(50 * time.Millisecond)
	start := time.Now()
	if err := b.wait(context.Background()); err != nil {
		t.Fatal(err)
	}
	if d := time.Since(start); d < 45*time.Millisecond {
		t.Fatalf("sent %v into a 50ms pause", d)
	}
}

// TestSyncStaysUnderPlaneLimit syncs a workspace about the size of a real
// one against a fake Plane that enforces 60 requests per sliding minute, with
// time scaled down 100×. The production bucket settings must never draw a
// 429; the old ones (burst 40, one a second) did, which is what made opening
// an item during the launch sync wait out retries.
func TestSyncStaysUnderPlaneLimit(t *testing.T) {
	const scale = 100
	window := time.Minute / scale

	run := func(t *testing.T, b *bucket) (limited, calls int, board, total time.Duration) {
		keyring.MockInit()
		vault.Reset()
		t.Setenv("HOME", t.TempDir())
		t.Setenv("XDG_CONFIG_HOME", t.TempDir())
		if err := os.MkdirAll(config.AppDir(), 0o700); err != nil {
			t.Fatal(err)
		}
		var mu sync.Mutex
		var sent []time.Time
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			now := time.Now()
			mu.Lock()
			for len(sent) > 0 && now.Sub(sent[0]) >= window {
				sent = sent[1:]
			}
			calls++
			over := len(sent) >= 60
			if over {
				limited++
			} else {
				sent = append(sent, now)
			}
			mu.Unlock()
			if over {
				w.Header().Set("Retry-After", "0")
				w.WriteHeader(http.StatusTooManyRequests)
				return
			}
			fakeWorkspace(w, strings.TrimPrefix(r.URL.Path, "/api/v1/workspaces/ws"))
		}))
		defer srv.Close()
		config.Override(func(c *config.Config) { c.Plane.BaseURL = srv.URL })

		c := New()
		c.auth.token = &Token{AccessToken: "tok", Workspace: "ws", Expiry: time.Now().Add(time.Hour)}
		c.api = &client{auth: c.auth, bucket: b}
		ctx := context.Background()
		start := time.Now()
		if _, err := c.Sync(ctx, false); err != nil {
			t.Fatalf("Sync: %v", err)
		}
		board = time.Since(start)
		c.Enrich(ctx, false) // the old settings can fail here; only the count matters
		total = time.Since(start)
		mu.Lock()
		defer mu.Unlock()
		return limited, calls, board, total
	}

	t.Run("production", func(t *testing.T) {
		limited, calls, board, total := run(t, newBucket(bucketLimit, bucketReserve, window))
		t.Logf("%d calls, %d limited; board after %v, all after %v (×%d for real time)", calls, limited, board, total, scale)
		if limited > 0 {
			t.Errorf("%d of %d calls drew a 429", limited, calls)
		}
	})
	t.Run("old settings", func(t *testing.T) {
		limited, calls, _, _ := run(t, newBucket(100, 0, window))
		t.Logf("%d calls, %d limited", calls, limited)
		if limited == 0 {
			t.Error("the old settings no longer exceed the limit; this test doesn't show anything")
		}
	})
}

// fakeWorkspace answers like a workspace with 4 projects, each with 10
// modules, 3 current cycles and 150 items, 20 of them in Needs Review.
func fakeWorkspace(w http.ResponseWriter, p string) {
	switch {
	case p == "/api/v1/users/me/":
		fmt.Fprint(w, `{"id":"me","display_name":"Me"}`)
	case p == "/members/":
		fmt.Fprint(w, `[]`)
	case p == "/projects/":
		fmt.Fprint(w, `[{"id":"p1","name":"A","identifier":"A"},{"id":"p2","name":"B","identifier":"B"},`+
			`{"id":"p3","name":"C","identifier":"C"},{"id":"p4","name":"D","identifier":"D"}]`)
	case strings.HasSuffix(p, "/states/"):
		fmt.Fprint(w, `[{"id":"todo","name":"Todo","group":"unstarted"},{"id":"rev","name":"Needs Review","group":"started"}]`)
	case strings.HasSuffix(p, "/labels/"):
		fmt.Fprint(w, `[]`)
	case strings.HasSuffix(p, "/modules/"):
		var m []string
		for i := range 10 {
			m = append(m, fmt.Sprintf(`{"id":"m%d","name":"M%d"}`, i, i))
		}
		fmt.Fprint(w, "["+strings.Join(m, ",")+"]")
	case strings.HasSuffix(p, "/cycles/"):
		var cy []string
		for i := range 3 {
			cy = append(cy, fmt.Sprintf(`{"id":"c%d","name":"C%d","start_date":"2026-01-01","end_date":"2099-01-01"}`, i, i))
		}
		fmt.Fprint(w, "["+strings.Join(cy, ",")+"]")
	case strings.HasSuffix(p, "/work-items/"):
		var it []string
		for i := range 150 {
			st := "todo"
			if i < 20 {
				st = "rev"
			}
			it = append(it, fmt.Sprintf(`{"id":"i%d","name":"Item","sequence_id":%d,"state":%q,"updated_at":"2026-12-01"}`, i, i+1, st))
		}
		fmt.Fprint(w, "["+strings.Join(it, ",")+"]")
	case strings.HasSuffix(p, "/module-issues/"), strings.HasSuffix(p, "/cycle-issues/"), strings.HasSuffix(p, "/comments/"):
		fmt.Fprint(w, `[]`)
	default:
		w.WriteHeader(http.StatusNotFound)
	}
}
