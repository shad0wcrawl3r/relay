package main

import (
	"encoding/json"
	"errors"
	"fmt"
	"strings"

	"github.com/shad0wcrawl3r/relay/internal/ai"
	"github.com/shad0wcrawl3r/relay/internal/config"
)

// Sections of config.toml a built-in plugin may read or change (its
// manifest's config:<section> / config-rw:<section> grant, which the Rust
// app checks): the settings the Wails app shares with the native Plane
// plugin. No secret is in any of them, and [privacy] goes through the
// Locked. methods. Values aren't logged.

// PluginPlaneConfig is [plane], without the client secret.
type PluginPlaneConfig struct {
	BaseURL      string `json:"baseUrl"`
	AppURL       string `json:"appUrl"`
	ClientID     string `json:"clientId"`
	Workspace    string `json:"workspace"`
	RedirectPort int    `json:"redirectPort"`
	Scope        string `json:"scope"`
}

type PluginAgentConfig struct {
	Name  string `json:"name"`
	Label string `json:"label"`
}

type PluginSyncConfig struct {
	IntervalSeconds int `json:"intervalSeconds"`
}

type PluginProjectsConfig struct {
	Order   []string          `json:"order"`
	Colors  map[string]string `json:"colors"`
	Capture string            `json:"capture"`
}

type PluginPlanningConfig struct {
	Buffer    bool   `json:"buffer"`
	BufferOrg string `json:"bufferOrg"`
}

type PluginShipLogConfig struct {
	Repo string `json:"repo"`
}

// PluginPrompts is the system prompt Relay sends for each editable prompt
// (Settings → AI → Prompts): the user's, or Relay's own. Read-only; the
// reply formats Relay parses aren't in it, the plugin adds its own.
type PluginPrompts map[string]string

// configSection points each section at its fields in a Config, as the JSON
// shape above.
func configSection(c *config.Config, section string) (any, error) {
	switch section {
	case "plane":
		return &PluginPlaneConfig{c.Plane.BaseURL, c.Plane.AppURL, c.Plane.ClientID, c.Plane.Workspace, c.Plane.RedirectPort, c.Plane.Scope}, nil
	case "agent":
		return &PluginAgentConfig{c.Agent.Name, c.Agent.Label}, nil
	case "sync":
		return &PluginSyncConfig{c.Sync.IntervalSeconds}, nil
	case "projects":
		order := append([]string{}, c.Projects.Order...)
		colors := map[string]string{}
		for k, v := range c.Projects.Colors {
			colors[strings.ToUpper(k)] = v
		}
		return &PluginProjectsConfig{order, colors, c.Projects.Capture}, nil
	case "planning":
		return &PluginPlanningConfig{c.Planning.Buffer, c.Planning.BufferOrg}, nil
	case "shiplog":
		return &PluginShipLogConfig{c.ShipLog.Repo}, nil
	case "prompts":
		out := PluginPrompts{}
		for _, d := range ai.Prompts() {
			out[d.ID] = d.Default
			if custom := strings.TrimSpace(c.AI.Prompts[d.ID]); custom != "" {
				out[d.ID] = custom
			}
		}
		return &out, nil
	}
	return nil, fmt.Errorf("no settings section %q for plugins", section)
}

// ConfigGet returns a settings section.
func (s *PluginHostService) ConfigGet(section string) (any, error) {
	return configSection(config.GetConfig(), section)
}

// pluginWritable are the sections a config-rw grant may change.
var pluginWritable = map[string]bool{"projects": true, "planning": true, "shiplog": true}

// ConfigSet changes the fields given in fields (a JSON object) of a section
// and saves config.toml.
func (s *PluginHostService) ConfigSet(section string, fields json.RawMessage) error {
	if !pluginWritable[section] {
		return fmt.Errorf("plugins can't change the %q settings", section)
	}
	var probe map[string]json.RawMessage
	if json.Unmarshal(fields, &probe) != nil {
		return errors.New("settings must be a JSON object")
	}
	cur, err := configSection(config.GetConfig(), section)
	if err != nil {
		return err
	}
	// Decoding onto the current values changes only the fields given.
	if err := json.Unmarshal(fields, cur); err != nil {
		return fmt.Errorf("settings: %w", err)
	}
	return config.Update(func(c *config.Config) {
		switch v := cur.(type) {
		case *PluginProjectsConfig:
			c.Projects.Order, c.Projects.Colors, c.Projects.Capture = v.Order, v.Colors, v.Capture
		case *PluginPlanningConfig:
			c.Planning.Buffer, c.Planning.BufferOrg = v.Buffer, v.BufferOrg
		case *PluginShipLogConfig:
			c.ShipLog.Repo = v.Repo
		}
	})
}
