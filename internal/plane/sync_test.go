package plane

import (
	"context"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/shad0wcrawl3r/relay/internal/config"
	"github.com/shad0wcrawl3r/relay/internal/vault"
	"github.com/zalando/go-keyring"
)

// TestSyncBoardThenEnrich: the board pass makes no per-module or per-comment
// calls and carries those fields over from the last snapshot; Enrich fills
// them in; the next board pass reuses what Enrich fetched.
func TestSyncBoardThenEnrich(t *testing.T) {
	keyring.MockInit()
	vault.Reset()
	t.Setenv("HOME", t.TempDir())
	t.Setenv("XDG_CONFIG_HOME", t.TempDir())
	if err := os.MkdirAll(config.AppDir(), 0o700); err != nil {
		t.Fatal(err)
	}

	var mu sync.Mutex
	calls := map[string]int{}
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		p := strings.TrimPrefix(r.URL.Path, "/api/v1/workspaces/ws")
		kind := p
		switch {
		case strings.HasSuffix(p, "/module-issues/"):
			kind = "module-issues"
		case strings.HasSuffix(p, "/comments/"):
			kind = "comments"
		case strings.HasSuffix(p, "/work-items/"):
			kind = "work-items"
			f := r.URL.Query().Get("fields")
			if !strings.Contains(f, "name") || strings.Contains(f, "description") {
				t.Errorf("work-items fields = %q", f)
			}
		}
		mu.Lock()
		calls[kind]++
		mu.Unlock()
		switch {
		case p == "/api/v1/users/me/":
			fmt.Fprint(w, `{"id":"me","display_name":"Me"}`)
		case p == "/members/":
			fmt.Fprint(w, `[]`)
		case p == "/projects/":
			fmt.Fprint(w, `[{"id":"p1","name":"Proj","identifier":"P"}]`)
		case strings.HasSuffix(p, "/states/"):
			fmt.Fprint(w, `[{"id":"s1","name":"Needs Review","group":"started"}]`)
		case strings.HasSuffix(p, "/labels/"), strings.HasSuffix(p, "/cycles/"):
			fmt.Fprint(w, `[]`)
		case strings.HasSuffix(p, "/modules/"):
			fmt.Fprint(w, `[{"id":"m1","name":"Mod"}]`)
		case kind == "work-items":
			fmt.Fprint(w, `[{"id":"i1","name":"Item","sequence_id":1,"state":"s1","updated_at":"2026-12-01"}]`)
		case kind == "module-issues":
			fmt.Fprint(w, `[{"id":"r1","issue":"i1"}]`)
		case kind == "comments":
			fmt.Fprint(w, `[{"id":"c1","comment_html":"<p>hi</p>","created_at":"2026-12-02","actor":"me"}]`)
		default:
			t.Errorf("unexpected %s", r.URL.Path)
			w.WriteHeader(http.StatusNotFound)
		}
	}))
	defer srv.Close()
	config.Override(func(c *config.Config) { c.Plane.BaseURL = srv.URL })

	c := New()
	c.auth.token = &Token{AccessToken: "tok", Workspace: "ws", Expiry: time.Now().Add(time.Hour)}
	c.api = &client{auth: c.auth, bucket: newBucket(100, 0, time.Millisecond)}
	// The display cache from the last run.
	c.last = Snapshot{Connected: true, Workspace: "ws", Cached: true, SyncedAt: time.Now().Add(-time.Hour),
		Projects: []Project{{ID: "p1", Items: []Item{{ID: "i1", ModuleIDs: []string{"old"}, CommentCount: 3}}}}}
	item := func(s Snapshot) Item {
		t.Helper()
		if len(s.Projects) != 1 || len(s.Projects[0].Items) != 1 {
			t.Fatalf("snapshot %+v", s)
		}
		return s.Projects[0].Items[0]
	}
	count := func(kind string) int {
		mu.Lock()
		defer mu.Unlock()
		return calls[kind]
	}
	ctx := context.Background()

	snap, err := c.Sync(ctx, false)
	if err != nil {
		t.Fatal(err)
	}
	if n := count("module-issues") + count("comments"); n != 0 {
		t.Errorf("board pass made %d membership/comment calls", n)
	}
	if it := item(snap); !slices.Equal(it.ModuleIDs, []string{"old"}) || it.CommentCount != 3 {
		t.Errorf("board pass didn't carry over: %+v", it)
	}
	if snap.Cached {
		t.Error("live snapshot still marked cached")
	}

	snap, err = c.Enrich(ctx, false)
	if err != nil {
		t.Fatal(err)
	}
	if it := item(snap); !slices.Equal(it.ModuleIDs, []string{"m1"}) || it.CommentCount != 1 || it.LastCommentAt != "2026-12-02" {
		t.Errorf("after Enrich: %+v", it)
	}
	if it := item(c.Last()); !slices.Equal(it.ModuleIDs, []string{"m1"}) {
		t.Errorf("Enrich didn't publish: %+v", it)
	}

	snap, err = c.Sync(ctx, false)
	if err != nil {
		t.Fatal(err)
	}
	if it := item(snap); !slices.Equal(it.ModuleIDs, []string{"m1"}) || it.CommentCount != 1 {
		t.Errorf("second board pass: %+v", it)
	}
	if count("module-issues") != 1 || count("comments") != 1 || count("work-items") != 2 {
		t.Errorf("calls = %v", calls)
	}
}
