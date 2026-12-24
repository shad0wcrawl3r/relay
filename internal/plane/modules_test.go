package plane

import (
	"context"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/shad0wcrawl3r/relay/internal/config"
)

// A project with one item in module m1; fail answers paths with that suffix.
func modulePlane(t *testing.T, fail *string, status *int, body *string) *Client {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch p := r.URL.Path; {
		case *fail != "" && strings.HasSuffix(p, *fail):
			w.WriteHeader(*status)
			fmt.Fprint(w, *body)
		case strings.HasSuffix(p, "/projects/"):
			fmt.Fprint(w, `[{"id":"p","name":"Pub","identifier":"PUB"}]`)
		case strings.HasSuffix(p, "/modules/"):
			fmt.Fprint(w, `[{"id":"m1","name":"Client"}]`)
		case strings.HasSuffix(p, "/module-issues/"):
			fmt.Fprint(w, `[{"issue":"i1"}]`)
		case strings.HasSuffix(p, "/work-items/"):
			fmt.Fprint(w, `[{"id":"i1","name":"client secret item"}]`)
		default:
			fmt.Fprint(w, `[]`)
		}
	}))
	t.Cleanup(srv.Close)
	config.Override(func(c *config.Config) { c.Plane.BaseURL = srv.URL })
	c := New()
	c.auth.token = &Token{AccessToken: "t", Workspace: "acme", Expiry: time.Now().Add(time.Hour)}
	return c
}

func TestModuleFailureNeverUnlocksALockedModule(t *testing.T) {
	t.Cleanup(func() { config.Override(func(c *config.Config) { c.Privacy.Locked = nil }) })
	for _, path := range []string{"/modules/", "/module-issues/"} {
		config.Override(func(c *config.Config) { c.Privacy.Locked = []string{"module:m1"} })
		fail, status, body := "", http.StatusBadGateway, `{}`
		c := modulePlane(t, &fail, &status, &body)
		ctx := context.Background()
		if _, err := c.projectMeta(ctx, "p", true); err != nil {
			t.Fatal(err)
		}
		fail = path
		if _, err := c.projectMeta(ctx, "p", true); err == nil {
			t.Errorf("%s: a failed module request synced", path)
		}

		// Plane saying modules are off is the one answer read as none.
		status, body = http.StatusBadRequest, `{"error":"Modules are not enabled for this project"}`
		if _, err := c.projectMeta(ctx, "p", true); err != nil {
			t.Errorf("%s: modules off: %v", path, err)
		}

		// With no module lock it isn't fatal, but the gap isn't cached.
		config.Override(func(c *config.Config) { c.Privacy.Locked = nil })
		c.meta = map[string]*meta{}
		status, body = http.StatusBadGateway, `{}`
		m, err := c.projectMeta(ctx, "p", false)
		if err != nil || len(m.modules) != 0 || c.meta["p"] != nil {
			t.Errorf("%s: err=%v cached=%v", path, err, c.meta["p"] != nil)
		}
	}
}

// An item added to a locked module after its metadata was kept is redacted by
// the next ordinary sync, and refused on opening before that.
func TestNewItemInALockedModuleIsNeverShown(t *testing.T) {
	t.Cleanup(func() { config.Override(func(c *config.Config) { c.Privacy.Locked = nil }) })
	// added: i2 is created in m1. midSync: that happens as items are listed.
	added, midSync := false, false
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch p := r.URL.Path; {
		case strings.HasSuffix(p, "/projects/"):
			fmt.Fprint(w, `[{"id":"p","name":"Pub","identifier":"PUB"}]`)
		case strings.HasSuffix(p, "/modules/"):
			fmt.Fprint(w, `[{"id":"m1","name":"Client"}]`)
		case strings.HasSuffix(p, "/module-issues/") && added:
			fmt.Fprint(w, `[{"issue":"i1"},{"issue":"i2"}]`)
		case strings.HasSuffix(p, "/module-issues/"):
			fmt.Fprint(w, `[{"issue":"i1"}]`)
		case strings.HasSuffix(p, "/work-items/"):
			added = added || midSync
			if added {
				fmt.Fprint(w, `[{"id":"i1","name":"old"},{"id":"i2","name":"new"}]`)
			} else {
				fmt.Fprint(w, `[{"id":"i1","name":"old"}]`)
			}
		case strings.HasSuffix(p, "/work-items/i2/"):
			fmt.Fprint(w, `{"id":"i2","name":"new"}`)
		default:
			fmt.Fprint(w, `[]`)
		}
	}))
	t.Cleanup(srv.Close)
	config.Override(func(c *config.Config) {
		c.Plane.BaseURL = srv.URL
		c.Privacy.Locked = []string{"module:m1"}
	})
	ctx := context.Background()
	for _, mid := range []bool{false, true} {
		added, midSync = false, false
		c := New()
		c.auth.token = &Token{AccessToken: "t", Workspace: "acme", Expiry: time.Now().Add(time.Hour)}
		sync := func() Project {
			p, err := c.syncProject(ctx, rawProject{ID: "p", Identifier: "PUB"}, false)
			if err != nil {
				t.Fatal(err)
			}
			return NewLocks().Redact(Snapshot{Projects: []Project{p}}).Projects[0]
		}
		sync()
		if mid {
			midSync = true
		} else {
			added = true
			d, err := c.Detail(ctx, "p", "i2")
			if err != nil || !NewLocks().InLockedModule(d.Item) {
				t.Errorf("opened before a sync: modules=%v err=%v", d.ModuleIDs, err)
			}
		}
		if p := sync(); len(p.Items) != 0 || p.HiddenItems != 2 {
			t.Errorf("mid-sync %v: shown %+v", mid, p.Items)
		}
	}
}
