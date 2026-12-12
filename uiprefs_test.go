package main

import (
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/shad0wcrawl3r/relay/internal/plane"
	"github.com/shad0wcrawl3r/relay/internal/vault"
	"github.com/zalando/go-keyring"
)

func TestUIPrefs(t *testing.T) {
	keyring.MockInit()
	vault.Reset()
	dir := t.TempDir()
	s := &PrefsService{
		projects: func() []plane.Project {
			return []plane.Project{{ID: "pub"}, {ID: "priv", Private: true}}
		},
		path: filepath.Join(dir, "ui-prefs.json"),
	}
	if got := s.Get(); got.Route != "attention" || got.Rail {
		t.Fatalf("defaults = %+v", got)
	}
	if err := s.Set(UIPrefs{Route: "project", ProjectID: "pub", Rail: true}); err != nil {
		t.Fatal(err)
	}
	if got := s.Get(); got != (UIPrefs{Route: "project", ProjectID: "pub", Rail: true}) {
		t.Fatalf("Get = %+v", got)
	}
	// On disk it's ciphertext, not the project ID.
	raw, _ := os.ReadFile(s.path)
	if strings.Contains(string(raw), "pub") || strings.Contains(string(raw), "project") {
		t.Fatalf("prefs stored in the clear: %q", raw)
	}
	// A private project's board, or an unknown one, is never stored.
	for _, id := range []string{"priv", "gone"} {
		if err := s.Set(UIPrefs{Route: "project", ProjectID: id}); err != nil {
			t.Fatal(err)
		}
		if got := s.Get(); got.Route != "attention" || got.ProjectID != "" {
			t.Fatalf("project %s stored: %+v", id, got)
		}
	}
	if err := s.Set(UIPrefs{Route: "nowhere"}); err == nil {
		t.Fatal("unknown route accepted")
	}
	if err := s.Set(UIPrefs{Route: "terminal", ProjectID: "pub"}); err != nil {
		t.Fatal(err)
	}
	if got := s.Get(); got.ProjectID != "" {
		t.Fatalf("project kept off the project route: %+v", got)
	}
}
