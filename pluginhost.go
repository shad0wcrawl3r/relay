package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"path/filepath"
	"regexp"
	"slices"
	"sync"

	"github.com/shad0wcrawl3r/relay/internal/ai"
	"github.com/shad0wcrawl3r/relay/internal/buffer"
	"github.com/shad0wcrawl3r/relay/internal/config"
	"github.com/shad0wcrawl3r/relay/internal/keychain"
	"github.com/shad0wcrawl3r/relay/internal/logs"
	"github.com/shad0wcrawl3r/relay/internal/plane"
	"github.com/shad0wcrawl3r/relay/internal/vault"
)

// PluginHostService is the core side of what native plugins may ask for
// (design/plugins-native.md §4): their stored values, their secrets and
// model completions. The Rust app checks each plugin's permissions and
// prefixes every key with "plugin/<id>/" before calling; this side only
// accepts keys in that form, so it can never reach Relay's own entries.
// Nothing here logs keys, values, prompts or replies.
type PluginHostService struct {
	mu    sync.Mutex
	path  string
	ai    *AIService
	posts *PostService
	// plane serves the Locked. methods (pluginlocked.go).
	plane *PlaneService
	calls pluginCalls
	// emit sends an event to the app; tests replace it.
	emit func(name string, data any)
}

func newPluginHostService(aiSvc *AIService, posts *PostService, planeSvc *PlaneService) *PluginHostService {
	return &PluginHostService{path: filepath.Join(config.AppDir(), "plugin-data.json"), ai: aiSvc, posts: posts, plane: planeSvc, emit: emit}
}

const (
	maxPluginValue = 1 << 20
	maxPluginData  = 32 << 20
	maxPluginKeys  = 4096
)

// pluginKey is "plugin/<plugin id>/<key>", as relay-plugin's gate::namespaced makes it.
var pluginKey = regexp.MustCompile(`^plugin/[a-z0-9][a-z0-9.-]*/[^\x00-\x1f]{1,200}$`)

func checkPluginKey(key string) error {
	if !pluginKey.MatchString(key) {
		return errors.New("not a plugin key")
	}
	return nil
}

// pluginData is plugin-data.json: values, and the names of the keychain
// entries plugins made, so clearing Relay's data can remove them.
type pluginData struct {
	Values  map[string][]byte `json:"values"`
	Secrets []string          `json:"secrets"`
}

func (s *PluginHostService) load() (pluginData, error) {
	d := pluginData{Values: map[string][]byte{}}
	b, err := vault.ReadFile(s.path)
	if err != nil {
		// Nothing saved yet reads as empty; anything else is an error, so a
		// write can't replace data it couldn't read.
		if errors.Is(err, fs.ErrNotExist) {
			return d, nil
		}
		return d, err
	}
	if err := json.Unmarshal(b, &d); err != nil {
		return d, fmt.Errorf("plugin data: %w", err)
	}
	if d.Values == nil {
		d.Values = map[string][]byte{}
	}
	return d, nil
}

func (s *PluginHostService) save(d pluginData) error {
	b, err := json.Marshal(d)
	if err != nil {
		return err
	}
	return vault.WriteFile(s.path, b)
}

// VaultGet returns a plugin's stored value; found is false when there's none.
func (s *PluginHostService) VaultGet(key string) (PluginValue, error) {
	if err := checkPluginKey(key); err != nil {
		return PluginValue{}, err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	d, err := s.load()
	if err != nil {
		return PluginValue{}, err
	}
	v, ok := d.Values[key]
	return PluginValue{Found: ok, Value: v}, nil
}

// PluginValue is a stored value; JSON carries Value as base64.
type PluginValue struct {
	Found bool   `json:"found"`
	Value []byte `json:"value"`
}

// VaultPut stores a plugin's value, at most 1 MiB, vault-encrypted.
func (s *PluginHostService) VaultPut(key string, value []byte) error {
	if err := checkPluginKey(key); err != nil {
		return err
	}
	if len(value) > maxPluginValue {
		return errors.New("value is larger than 1 MiB")
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	d, err := s.load()
	if err != nil {
		return err
	}
	if _, ok := d.Values[key]; !ok && len(d.Values) >= maxPluginKeys {
		return errors.New("plugins have stored too many values")
	}
	total := len(value)
	for k, v := range d.Values {
		if k != key {
			total += len(v)
		}
	}
	if total > maxPluginData {
		return errors.New("plugins have stored more than 32 MiB")
	}
	d.Values[key] = value
	return s.save(d)
}

// VaultDelete removes a plugin's value; removing one that isn't there is fine.
func (s *PluginHostService) VaultDelete(key string) error {
	if err := checkPluginKey(key); err != nil {
		return err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	d, err := s.load()
	if err != nil {
		return err
	}
	if _, ok := d.Values[key]; !ok {
		return nil
	}
	delete(d.Values, key)
	return s.save(d)
}

// PluginSecret is a secret; Value is empty when not Found.
type PluginSecret struct {
	Found bool   `json:"found"`
	Value string `json:"value"`
}

// grantedSecrets are Relay's own keychain entries a built-in plugin may
// read (its manifest's secret:<name> grant, which the app checks and
// allows only for built-ins). Read only: Settings still sets them.
var grantedSecrets = []string{"devto-api-key", "buffer-client-secret", "buffer-insights-key", buffer.KeychainAccount, buffer.DevKeychainAccount, "plane-client-secret", plane.KeychainAccount}

// writableSecrets are the granted entries a built-in plugin may also write
// (its secret-rw:<name> grant): the Buffer sign-in, which the Buffer plugin
// refreshes and replaces, and the secret of the user's own Buffer app; the Plane
// sign-in, which the Plane plugin mints and replaces. They aren't recorded as plugin secrets: clearing
// Relay's data already removes them.
var writableSecrets = []string{buffer.KeychainAccount, buffer.DevKeychainAccount, "buffer-client-secret", plane.KeychainAccount}

// SecretGet reads a plugin's secret from the keychain, or a granted one of Relay's.
func (s *PluginHostService) SecretGet(key string) (PluginSecret, error) {
	if err := checkPluginKey(key); err != nil && !slices.Contains(grantedSecrets, key) {
		return PluginSecret{}, err
	}
	// An override in the environment wins, as it does for relay-core.
	if slices.Contains(grantedSecrets, key) {
		if v, ok := config.EnvSecret(key); ok {
			return PluginSecret{Found: true, Value: v}, nil
		}
	}
	v, err := keychain.Get(config.KeyringService, key)
	if errors.Is(err, keychain.ErrNotFound) {
		return PluginSecret{}, nil
	}
	if err != nil {
		return PluginSecret{}, err
	}
	return PluginSecret{Found: true, Value: v}, nil
}

// SecretSet stores a plugin's secret in the keychain; an empty value deletes it.
func (s *PluginHostService) SecretSet(key, value string) error {
	if len(value) > 16<<10 {
		return errors.New("secret is larger than 16 KiB")
	}
	if slices.Contains(writableSecrets, key) {
		if value == "" {
			if err := keychain.Delete(config.KeyringService, key); err != nil && !errors.Is(err, keychain.ErrNotFound) {
				return err
			}
			return nil
		}
		return keychain.Set(config.KeyringService, key, value)
	}
	if err := checkPluginKey(key); err != nil {
		return err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	d, err := s.load()
	if err != nil {
		return err
	}
	if value == "" {
		if err := keychain.Delete(config.KeyringService, key); err != nil && !errors.Is(err, keychain.ErrNotFound) {
			return err
		}
		if i := slices.Index(d.Secrets, key); i >= 0 {
			d.Secrets = slices.Delete(d.Secrets, i, i+1)
			return s.save(d)
		}
		return nil
	}
	// Recorded first, so a secret is never in the keychain without its name
	// here for clearing.
	if !slices.Contains(d.Secrets, key) {
		d.Secrets = append(d.Secrets, key)
		if err := s.save(d); err != nil {
			return err
		}
	}
	return keychain.Set(config.KeyringService, key, value)
}

// secretNames lists the keychain entries plugins made, for clearing data.
func (s *PluginHostService) secretNames() []string {
	s.mu.Lock()
	defer s.mu.Unlock()
	d, err := s.load()
	if err != nil {
		return nil
	}
	return d.Secrets
}

// AiComplete sends a plugin's prompt to the selected model. plane says the
// plugin can see Plane data (the app decides from its manifest); its
// content then counts as Plane content from the given lock keys, so private
// projects only reach a private provider, and with no keys it's treated as
// private (ai.Plane fails closed).
func (s *PluginHostService) AiComplete(ctx context.Context, plane bool, keys []string, system, prompt string) (string, error) {
	st := s.ai.Status()
	if !st.Ready {
		return "", ai.ErrNoProvider
	}
	origin := ai.Local()
	if plane {
		origin = ai.Plane(keys...)
	}
	return s.ai.client.Complete(ctx, origin, st.Provider, st.Model, system, prompt)
}

// Dir is Relay's app dir: plugins are installed in its "plugins" folder and
// their sockets live under its "run" folder.
func (s *PluginHostService) Dir() string { return config.AppDir() }

var pluginLog = logs.For("plugins")

// Log writes a plugin's message to the in-memory logs, under the plugin's id.
func (s *PluginHostService) Log(plugin, level, message string) error {
	if !pluginID.MatchString(plugin) {
		return errors.New("not a plugin id")
	}
	if len(message) > 4<<10 {
		message = message[:4<<10] + "…"
	}
	switch level {
	case "debug":
		pluginLog.Debug(message, "plugin", plugin)
	case "info":
		pluginLog.Info(message, "plugin", plugin)
	case "warn":
		pluginLog.Warn(message, "plugin", plugin)
	case "error":
		pluginLog.Error(message, "plugin", plugin)
	default:
		return fmt.Errorf("bad log level %q", level)
	}
	return nil
}

var pluginID = regexp.MustCompile(`^[a-z0-9][a-z0-9.-]*$`)
