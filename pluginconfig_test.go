package main

import (
	"encoding/json"
	"os"
	"strings"
	"testing"

	"github.com/shad0wcrawl3r/relay/internal/ai"
	"github.com/shad0wcrawl3r/relay/internal/config"
)

func TestPluginConfig(t *testing.T) {
	t.Chdir(t.TempDir())
	if err := os.WriteFile("config.toml", nil, 0o600); err != nil {
		t.Fatal(err)
	}
	before := *config.GetConfig()
	t.Cleanup(func() { config.Override(func(c *config.Config) { *c = before }) })
	config.Override(func(c *config.Config) {
		c.Plane.BaseURL, c.Plane.ClientID, c.Plane.ClientSecret, c.Plane.RedirectPort = "https://api.plane.so", "cid", "top-secret", 8765
		c.Projects.Order, c.Projects.Colors, c.Projects.Capture = []string{"ENG"}, map[string]string{"eng": "blue"}, "ENG"
	})
	s := &PluginHostService{}

	v, err := s.ConfigGet("plane")
	if err != nil {
		t.Fatal(err)
	}
	b, _ := json.Marshal(v)
	if strings.Contains(string(b), "top-secret") || !strings.Contains(string(b), `"redirectPort":8765`) {
		t.Fatalf("plane section = %s", b)
	}
	v, _ = s.ConfigGet("projects")
	if b, _ := json.Marshal(v); string(b) != `{"order":["ENG"],"colors":{"ENG":"blue"},"capture":"ENG"}` {
		t.Fatalf("projects section = %s", b)
	}
	for _, bad := range []string{"ai", "privacy", "devto", ""} {
		if _, err := s.ConfigGet(bad); err == nil {
			t.Errorf("ConfigGet(%q) accepted", bad)
		}
	}

	// Only the fields given change.
	if err := s.ConfigSet("projects", json.RawMessage(`{"capture":"WEB"}`)); err != nil {
		t.Fatal(err)
	}
	c := config.GetConfig()
	if c.Projects.Capture != "WEB" || len(c.Projects.Order) != 1 || c.Projects.Colors["ENG"] != "blue" {
		t.Fatalf("after ConfigSet: %+v", c.Projects)
	}
	if err := s.ConfigSet("planning", json.RawMessage(`{"buffer":true}`)); err != nil || !config.GetConfig().Planning.Buffer {
		t.Fatalf("planning: %v", err)
	}
	for section, body := range map[string]string{"plane": `{"baseUrl":"https://evil"}`, "agent": `{}`, "projects": `[1]`, "shiplog": `{"repo":5}`} {
		if err := s.ConfigSet(section, json.RawMessage(body)); err == nil {
			t.Errorf("ConfigSet(%s, %s) accepted", section, body)
		}
	}
	if config.GetConfig().Plane.BaseURL != "https://api.plane.so" {
		t.Fatal("plane settings changed")
	}

	// The prompts the plugin sends: the user's where set, else Relay's own; read-only.
	config.Override(func(c *config.Config) {
		c.AI.Prompts = map[string]string{ai.PromptShipSocial: "Mine {limit}", ai.PromptShipArticle: "  "}
	})
	v, err = s.ConfigGet("prompts")
	if err != nil {
		t.Fatal(err)
	}
	p := *v.(*PluginPrompts)
	if p[ai.PromptShipSocial] != "Mine {limit}" || p[ai.PromptShipArticle] != ai.SystemPrompt(ai.PromptShipArticle) || p[ai.PromptShipArticle] == "" {
		t.Fatalf("prompts = %v", p)
	}
	if err := s.ConfigSet("prompts", json.RawMessage(`{"ship-social":"x"}`)); err == nil {
		t.Error("prompts are read-only")
	}
}
