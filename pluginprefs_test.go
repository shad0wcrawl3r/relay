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
	if got := string(s.GetPlugins()); got != "{}" {
		t.Fatalf("default = %s", got)
	}
	state := json.RawMessage(`{"off":["relay.buffer"],"links":[]}`)
	if err := s.SetPlugins(state); err != nil {
		t.Fatal(err)
	}
	if got := string(s.GetPlugins()); got != string(state) {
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
	if got := string(s.GetPlugins()); got != string(state) {
		t.Fatalf("a refused Set changed the state: %s", got)
	}
}
