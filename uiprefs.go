package main

import (
	"context"
	"encoding/json"
	"errors"
	"path/filepath"
	"sync"

	"github.com/shad0wcrawl3r/relay/internal/config"
	"github.com/shad0wcrawl3r/relay/internal/plane"
	"github.com/shad0wcrawl3r/relay/internal/vault"
)

// UIPrefs is what the native app remembers between launches: IDs and
// choices only, as the webview keeps in localStorage (lib/prefs.ts). It's
// vault-encrypted like everything else Relay writes.
type UIPrefs struct {
	// Route is the view to reopen: attention, project, editor, buffer,
	// timeline, terminal or settings.
	Route string `json:"route"`
	// ProjectID goes with Route "project". A private project's board is
	// remembered for the session only, so it's never stored.
	ProjectID string `json:"projectId,omitempty"`
	// Rail is the icon-only sidebar (⌘\).
	Rail bool `json:"rail"`
}

var uiRoutes = map[string]bool{"attention": true, "project": true, "editor": true, "buffer": true, "timeline": true, "terminal": true, "settings": true}

// PrefsService stores UIPrefs. Only relay-core serves it; the Wails app
// keeps using localStorage.
type PrefsService struct {
	projects func() []plane.Project
	path     string
	// pluginsPath holds the native app's plugin state (pluginprefs.go).
	pluginsPath string
	mu          sync.Mutex
}

func newPrefsService(ps *PlaneService) *PrefsService {
	return &PrefsService{
		projects:    func() []plane.Project { return ps.client.Last().Projects },
		path:        filepath.Join(config.AppDir(), "ui-prefs.json"),
		pluginsPath: filepath.Join(config.AppDir(), "plugin-prefs.json"),
	}
}

// pluginProjects reads the projects from the Plane plugin's board, for
// when it serves PlaneService. Nothing on failure: a project route is then
// saved as Attention.
func pluginProjects(call pluginCaller) func() []plane.Project {
	return func() []plane.Project {
		var snap plane.Snapshot
		if call(context.Background(), &snap, "PlaneService.Snapshot") != nil {
			return nil
		}
		return snap.Projects
	}
}

// Get returns the saved prefs, or the defaults when there are none or they
// can't be read.
func (s *PrefsService) Get() UIPrefs {
	s.mu.Lock()
	defer s.mu.Unlock()
	var p UIPrefs
	b, err := vault.ReadFile(s.path)
	if err != nil || json.Unmarshal(b, &p) != nil || !uiRoutes[p.Route] {
		return UIPrefs{Route: "attention", Rail: p.Rail}
	}
	return p
}

// Set saves the prefs. A route to a private project, or to one Relay doesn't
// know, is stored as Attention.
func (s *PrefsService) Set(p UIPrefs) error {
	if !uiRoutes[p.Route] {
		return errors.New("unknown route " + p.Route)
	}
	if p.Route != "project" {
		p.ProjectID = ""
	} else if !s.publicProject(p.ProjectID) {
		p.Route, p.ProjectID = "attention", ""
	}
	b, err := json.Marshal(p)
	if err != nil {
		return err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	return vault.WriteFile(s.path, b)
}

func (s *PrefsService) publicProject(id string) bool {
	for _, p := range s.projects() {
		if p.ID == id {
			return !p.Private
		}
	}
	return false
}
