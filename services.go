package main

import (
	"log"
	"runtime"

	"github.com/shad0wcrawl3r/relay/internal/buffer"
	"github.com/shad0wcrawl3r/relay/internal/config"
	"github.com/shad0wcrawl3r/relay/internal/logs"
)

// services are the Go services both front ends expose: the Wails app binds
// them, relay-core (the GPUI app's backend) serves them over internal/rpc.
type services struct {
	plane    *PlaneService
	posts    *PostService
	buffer   *BufferService
	ai       *AIService
	shipLog  *ShipLogService
	logs     *LogService
	settings *SettingsService
	term     *TerminalService
	guide    *GuideService
	update   *UpdateService
	prefs    *PrefsService
}

// newServices loads secrets and config, then builds the services. Nothing
// starts until each one's ServiceStartup.
func newServices() *services {
	// Before anything reads a secret; also moves old ones out of config.toml.
	config.LoadSecrets()
	cfg := config.GetConfig()
	logs.Configure(cfg.Logs.Enabled, cfg.Logs.Levels)
	logs.For("app").Notice("started", "os", runtime.GOOS)

	planeSvc := NewPlaneService()
	postSvc, err := NewPostService()
	if err != nil {
		log.Fatal(err)
	}
	if !releaseBuild {
		buffer.UseAccount(buffer.DevKeychainAccount)
	}
	bufferSvc := NewBufferService(postSvc, planeSvc)
	aiSvc := NewAIService(postSvc)
	planeSvc.plan = newBufferPlan(bufferSvc.client)
	return &services{
		plane:    planeSvc,
		posts:    postSvc,
		buffer:   bufferSvc,
		ai:       aiSvc,
		shipLog:  &ShipLogService{plane: planeSvc, posts: postSvc, ai: aiSvc},
		logs:     &LogService{},
		settings: &SettingsService{plane: planeSvc, posts: postSvc, buffer: bufferSvc},
		term:     NewTerminalService(),
		guide:    &GuideService{},
		update:   NewUpdateService(),
		prefs:    newPrefsService(planeSvc),
	}
}

// named lists the services with the names the UI calls them by: the type
// names, as in the Wails bindings.
func (s *services) named() map[string]any {
	return map[string]any{
		"PlaneService":    s.plane,
		"PostService":     s.posts,
		"BufferService":   s.buffer,
		"AIService":       s.ai,
		"ShipLogService":  s.shipLog,
		"LogService":      s.logs,
		"SettingsService": s.settings,
		"TerminalService": s.term,
		"GuideService":    s.guide,
		"UpdateService":   s.update,
		"PrefsService":    s.prefs,
	}
}
