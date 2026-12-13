package main

import (
	"encoding/json"
	"errors"

	"github.com/shad0wcrawl3r/relay/internal/vault"
)

// maxPluginPrefs bounds the plugin state the native app may store.
const maxPluginPrefs = 256 << 10

// GetPlugins returns the native app's plugin state as it last sent it:
// which plugins are off, how capabilities are linked, and where the flow
// editor's nodes sit. The Rust app owns its format; Go only keeps it,
// vault-encrypted. An empty object when nothing was saved or it can't be read.
func (s *PrefsService) GetPlugins() json.RawMessage {
	s.mu.Lock()
	defer s.mu.Unlock()
	b, err := vault.ReadFile(s.pluginsPath)
	if err != nil || !isJSONObject(b) {
		return json.RawMessage("{}")
	}
	return b
}

// SetPlugins saves the native app's plugin state: a JSON object, at most 256 KiB.
func (s *PrefsService) SetPlugins(state json.RawMessage) error {
	if len(state) > maxPluginPrefs {
		return errors.New("plugin state is too large")
	}
	if !isJSONObject(state) {
		return errors.New("plugin state must be a JSON object")
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	return vault.WriteFile(s.pluginsPath, state)
}

func isJSONObject(b []byte) bool {
	var m map[string]json.RawMessage
	return json.Unmarshal(b, &m) == nil && m != nil
}
