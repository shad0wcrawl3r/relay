package main

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/shad0wcrawl3r/relay/internal/ai"
	"github.com/shad0wcrawl3r/relay/internal/config"
	"github.com/shad0wcrawl3r/relay/internal/vault"
	"github.com/zalando/go-keyring"
)

func testPluginHost(t *testing.T) *PluginHostService {
	keyring.MockInit()
	vault.Reset()
	return &PluginHostService{path: filepath.Join(t.TempDir(), "plugin-data.json")}
}

func TestPluginHostValues(t *testing.T) {
	s := testPluginHost(t)
	const key = "plugin/acme.notes/draft"
	if v, err := s.VaultGet(key); err != nil || v.Found {
		t.Fatalf("empty store: %+v, %v", v, err)
	}
	if err := s.VaultPut(key, []byte("secret text")); err != nil {
		t.Fatal(err)
	}
	if v, err := s.VaultGet(key); err != nil || !v.Found || string(v.Value) != "secret text" {
		t.Fatalf("VaultGet = %+v, %v", v, err)
	}
	raw, _ := os.ReadFile(s.path)
	if strings.Contains(string(raw), "secret text") || strings.Contains(string(raw), "acme") {
		t.Fatalf("stored in the clear: %q", raw)
	}
	if err := s.VaultDelete(key); err != nil {
		t.Fatal(err)
	}
	if v, _ := s.VaultGet(key); v.Found {
		t.Fatal("still there after delete")
	}
	if err := s.VaultDelete(key); err != nil {
		t.Fatalf("deleting a missing value: %v", err)
	}
	if err := s.VaultPut(key, make([]byte, maxPluginValue+1)); err == nil {
		t.Fatal("a value over 1 MiB was accepted")
	}
}

func TestPluginHostRefusesOtherKeys(t *testing.T) {
	s := testPluginHost(t)
	for _, k := range []string{"", "data-key", "ai-anthropic", "plugin/", "plugin/acme", "plugin/Acme/x", "plugin/acme/", "plugin/acme/a\nb", "ai-openai"} {
		if _, err := s.VaultGet(k); err == nil {
			t.Errorf("VaultGet(%q) accepted", k)
		}
		if err := s.VaultPut(k, nil); err == nil {
			t.Errorf("VaultPut(%q) accepted", k)
		}
		if _, err := s.SecretGet(k); err == nil {
			t.Errorf("SecretGet(%q) accepted", k)
		}
		if err := s.SecretSet(k, "x"); err == nil {
			t.Errorf("SecretSet(%q) accepted", k)
		}
	}
}

func TestPluginHostGrantedSecretsAreReadOnly(t *testing.T) {
	s := testPluginHost(t)
	if err := keyring.Set(config.KeyringService, "devto-api-key", "dk"); err != nil {
		t.Fatal(err)
	}
	if v, err := s.SecretGet("devto-api-key"); err != nil || v.Value != "dk" {
		t.Fatalf("granted read: %+v, %v", v, err)
	}
	if err := s.SecretSet("devto-api-key", "x"); err == nil {
		t.Fatal("a plugin overwrote Relay's Dev.to key")
	}
	if _, err := s.SecretGet("ai-openai"); err == nil {
		t.Fatal("read an entry no plugin is granted")
	}
	if err := s.SecretSet("plane-client-secret", "x"); err == nil {
		t.Fatal("a plugin overwrote the Plane app's secret")
	}
	// The Plane sign-in is the Plane plugin's to mint and replace.
	if err := s.SecretSet("plane-oauth", `{"access_token":"a"}`); err != nil {
		t.Fatal(err)
	}
	if v, err := s.SecretGet("plane-oauth"); err != nil || v.Value != `{"access_token":"a"}` {
		t.Fatalf("plane-oauth: %+v, %v", v, err)
	}
}

func TestPluginHostGrantedSecretsFollowTheEnvironment(t *testing.T) {
	s := testPluginHost(t)
	if err := keyring.Set(config.KeyringService, "plane-client-secret", "from-keychain"); err != nil {
		t.Fatal(err)
	}
	t.Setenv("RELAY_PLANE_CLIENT_SECRET", "from-env")
	if v, err := s.SecretGet("plane-client-secret"); err != nil || !v.Found || v.Value != "from-env" {
		t.Fatalf("override: %+v, %v", v, err)
	}
	// Without it, the keychain's again.
	t.Setenv("RELAY_PLANE_CLIENT_SECRET", "")
	if v, err := s.SecretGet("plane-client-secret"); err != nil || v.Value != "from-keychain" {
		t.Fatalf("no override: %+v, %v", v, err)
	}
}

func TestPluginHostSecrets(t *testing.T) {
	s := testPluginHost(t)
	const key = "plugin/acme.notes/token"
	if v, err := s.SecretGet(key); err != nil || v.Found {
		t.Fatalf("no secret yet: %+v, %v", v, err)
	}
	if err := s.SecretSet(key, "t0ken"); err != nil {
		t.Fatal(err)
	}
	if v, err := keyring.Get(config.KeyringService, key); err != nil || v != "t0ken" {
		t.Fatalf("keychain has %q, %v", v, err)
	}
	if v, _ := s.SecretGet(key); !v.Found || v.Value != "t0ken" {
		t.Fatalf("SecretGet = %+v", v)
	}
	if got := s.secretNames(); len(got) != 1 || got[0] != key {
		t.Fatalf("secretNames = %v", got)
	}
	raw, _ := os.ReadFile(s.path)
	if strings.Contains(string(raw), "t0ken") {
		t.Fatal("the secret reached the data file")
	}
	if err := s.SecretSet(key, ""); err != nil {
		t.Fatal(err)
	}
	if _, err := keyring.Get(config.KeyringService, key); !errors.Is(err, keyring.ErrNotFound) {
		t.Fatalf("still in the keychain: %v", err)
	}
	if got := s.secretNames(); len(got) != 0 {
		t.Fatalf("secretNames after delete = %v", got)
	}
}

func TestPluginAiKeepsPrivateContentPrivate(t *testing.T) {
	keyring.MockInit()
	t.Chdir(t.TempDir())
	if err := os.WriteFile("config.toml", nil, 0o600); err != nil {
		t.Fatal(err)
	}
	before := *config.GetConfig()
	t.Cleanup(func() { config.Override(func(c *config.Config) { *c = before }) })
	config.Override(func(c *config.Config) {
		c.AI.Provider, c.AI.Model = "openai", "gpt-test"
		c.AI.Private, c.AI.Endpoints = nil, nil
		c.Privacy.Locked = []string{"project:ENG"}
	})
	if err := keyring.Set(config.KeyringService, "ai-openai", "sk-test"); err != nil {
		t.Fatal(err)
	}
	s := &PluginHostService{ai: NewAIService(nil)}
	if !s.ai.Status().Ready {
		t.Fatal("test setup: no provider ready")
	}
	ctx := context.Background()
	// A plugin that can see Plane data: a locked project, or no keys at all,
	// never reaches a provider that isn't private.
	for _, keys := range [][]string{{"project:ENG"}, nil} {
		if _, err := s.AiComplete(ctx, true, keys, "sys", "prompt"); !ai.IsPrivate(err) {
			t.Errorf("keys %v: err = %v, want the privacy refusal", keys, err)
		}
	}
}
