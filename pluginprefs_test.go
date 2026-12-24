package main

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/shad0wcrawl3r/relay/internal/vault"
	"github.com/zalando/go-keyring"
)

func TestPluginPrefs(t *testing.T) {
	keyring.MockInit()
	vault.Reset()
	s := &PrefsService{pluginsPath: filepath.Join(t.TempDir(), "plugin-prefs.json")}
	get := func() string {
		b, err := s.GetPlugins()
		if err != nil {
			t.Fatal(err)
		}
		return string(b)
	}
	if got := get(); got != "{}" {
		t.Fatalf("default = %s", got)
	}
	state := json.RawMessage(`{"off":["relay.buffer"],"links":[]}`)
	if err := s.SetPlugins(state); err != nil {
		t.Fatal(err)
	}
	if got := get(); got != string(state) {
		t.Fatalf("GetPlugins = %s", got)
	}
	raw, _ := os.ReadFile(s.pluginsPath)
	if strings.Contains(string(raw), "relay.buffer") {
		t.Fatalf("stored in the clear: %q", raw)
	}
	for _, bad := range []string{`[]`, `"x"`, `null`, `{`, `{"a":` + strings.Repeat(" ", maxPluginPrefs) + `1}`} {
		if s.SetPlugins(json.RawMessage(bad)) == nil {
			t.Errorf("SetPlugins(%.20q) was accepted", bad)
		}
	}
	if got := get(); got != string(state) {
		t.Fatalf("a refused Set changed the state: %s", got)
	}
}

func TestUnreadableStateIsNeverReplaced(t *testing.T) {
	keyring.MockInit()
	vault.Reset()
	dir := t.TempDir()
	damaged := []byte("RLYV1\x00 damaged")
	prefs := &PrefsService{pluginsPath: filepath.Join(dir, "plugin-prefs.json")}
	links := newIdeaLinks(filepath.Join(dir, "buffer-idea-links.json"))
	for _, p := range []string{prefs.pluginsPath, links.path} {
		if err := os.WriteFile(p, damaged, 0o600); err != nil {
			t.Fatal(err)
		}
	}
	if _, err := prefs.GetPlugins(); err == nil {
		t.Error("a damaged file read as empty")
	}
	if prefs.SetPlugins(json.RawMessage(`{}`)) == nil || links.add(IdeaLink{IdeaID: "i"}) == nil || links.check() == nil {
		t.Error("saved over a file that can't be read")
	}
	for _, p := range []string{prefs.pluginsPath, links.path} {
		if b, _ := os.ReadFile(p); string(b) != string(damaged) {
			t.Errorf("%s was replaced", filepath.Base(p))
		}
	}
	// Once it can be read again (here: it's gone), saving works.
	if err := os.Remove(links.path); err != nil {
		t.Fatal(err)
	}
	if err := links.add(IdeaLink{IdeaID: "i"}); err != nil {
		t.Fatal(err)
	}
}
