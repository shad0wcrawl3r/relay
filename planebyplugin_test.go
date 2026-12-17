package main

import (
	"context"
	"encoding/json"
	"errors"
	"slices"
	"testing"

	"github.com/shad0wcrawl3r/relay/internal/plane"
	"github.com/wailsapp/wails/v3/pkg/application"
)

// eventHost records the events services send.
type eventHost struct {
	wailsHost
	events []string
}

func (h *eventHost) Emit(name string, _ any) { h.events = append(h.events, name) }

// While the Plane plugin serves PlaneService, Go's copy stays quiet: no
// cache, no sync, no snapshot events, even after a lock change.
func TestPlaneQuietWhenThePluginServesIt(t *testing.T) {
	h, _, _ := lockedHost(t)
	rec := &eventHost{}
	prevHost := appHost
	appHost = rec
	t.Cleanup(func() { appHost = prevHost; planeByPlugin.Store(false) })

	h.plane.Lock("")
	if !slices.Contains(rec.events, "plane:snapshot") {
		t.Fatalf("without the plugin, Lock sends the board: %v", rec.events)
	}

	rec.events = nil
	planeByPlugin.Store(true)
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	if err := h.plane.ServiceStartup(ctx, application.ServiceOptions{}); err != nil {
		t.Fatal(err)
	}
	h.plane.Lock("")
	if err := h.LockedUnlock("project:ENG", "the plugin's name"); err != nil {
		t.Fatal(err)
	}
	if len(rec.events) != 0 {
		t.Fatalf("events while the plugin serves Plane: %v", rec.events)
	}
	// Core still keeps the lock table for the plugin.
	if st, err := h.LockedState(); err != nil || st.Unlocked["project:ENG"] == 0 {
		t.Fatalf("unlock not recorded: %+v %v", st, err)
	}
}

// PrefsService asks the plugin which projects are private.
func TestPrefsAskThePlanePlugin(t *testing.T) {
	var asked []string
	call := func(_ context.Context, out any, method string, _ ...any) error {
		asked = append(asked, method)
		b, _ := json.Marshal(plane.Snapshot{Projects: []plane.Project{{ID: "pub"}, {ID: "priv", Private: true}}})
		return json.Unmarshal(b, out)
	}
	s := &PrefsService{projects: pluginProjects(call)}
	if !s.publicProject("pub") || s.publicProject("priv") || s.publicProject("gone") {
		t.Fatal("wrong projects")
	}
	if asked[0] != "PlaneService.Snapshot" {
		t.Fatalf("asked %v", asked)
	}
	failing := func(context.Context, any, string, ...any) error { return errors.New("not running") }
	if (&PrefsService{projects: pluginProjects(failing)}).publicProject("pub") {
		t.Fatal("a project counts as public when the plugin can't say")
	}
}
