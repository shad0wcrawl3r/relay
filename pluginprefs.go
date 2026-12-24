package main

import (
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"

	"github.com/shad0wcrawl3r/relay/internal/vault"
)

// maxPluginPrefs bounds the plugin state the native app may store.
const maxPluginPrefs = 256 << 10

// GetPlugins returns the native app's plugin state as it last sent it:
// which plugins are off, how capabilities are linked, and where the flow
// editor's nodes sit. The Rust app owns its format; Go only keeps it,
// vault-encrypted. An empty object when nothing was saved; an error when
// something was and it can't be read.
func (s *PrefsService) GetPlugins() (json.RawMessage, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.readPlugins()
}

func (s *PrefsService) readPlugins() (json.RawMessage, error) {
	b, err := vault.ReadFile(s.pluginsPath)
	if errors.Is(err, os.ErrNotExist) {
		return json.RawMessage("{}"), nil
	}
	if err == nil && !isJSONObject(b) {
		err = errors.New("not a JSON object")
	}
	if err != nil {
		return nil, fmt.Errorf("couldn't read the saved plugin settings (%s): %w", filepath.Base(s.pluginsPath), err)
	}
	return b, nil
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
	// The state holds the index sequence number and the installed plugins'
	// hashes: never replace what couldn't be read.
	if _, err := s.readPlugins(); err != nil {
		return err
	}
	return vault.WriteFile(s.pluginsPath, state)
}

func isJSONObject(b []byte) bool {
	var m map[string]json.RawMessage
	return json.Unmarshal(b, &m) == nil && m != nil
}
