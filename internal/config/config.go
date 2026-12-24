package config

import (
	"errors"
	"log"
	"os"
	"path/filepath"
	"strings"
	"sync"

	"github.com/spf13/viper"
)

var (
	mu sync.RWMutex // guards cfg
	// writeMu serialises Update. fn runs without mu held, so it may call
	// GetConfig (directly or via helpers) without deadlocking.
	writeMu sync.Mutex
	cfg     Config
	v       = viper.New()
	// unreadable is set when config.toml exists but can't be read. Guarded
	// by mu.
	unreadable error
)

// ErrUnreadable: the lock list is unknown, so everything from Plane counts as
// locked, and nothing is written over the file.
var ErrUnreadable = errors.New("config.toml couldn't be read, so everything from Plane stays locked and settings can't be saved. Fix or remove the file, then restart Relay")

// Unreadable returns ErrUnreadable while the settings file can't be read.
func Unreadable() error {
	mu.RLock()
	defer mu.RUnlock()
	return unreadable
}

// SetUnreadable stands in for a damaged file; for tests.
func SetUnreadable(on bool) {
	mu.Lock()
	defer mu.Unlock()
	unreadable = nil
	if on {
		unreadable = ErrUnreadable
	}
}

func init() {
	v.SetEnvPrefix("RELAY")
	v.SetEnvKeyReplacer(strings.NewReplacer(".", "_"))
	v.AutomaticEnv()
	v.SetConfigFile(Path())
	v.SetConfigType("toml")
	v.SetDefault("plane.BASE_URL", "https://api.plane.so")
	v.SetDefault("plane.REDIRECT_PORT", 47821)
	// Empty: request no explicit scope, so Plane grants the scopes ticked on
	// the OAuth app. Asking for any scope the app lacks fails with invalid_scope.
	v.SetDefault("plane.SCOPE", "")
	v.SetDefault("sync.INTERVAL_SECONDS", 120)
	v.SetDefault("agent.NAME", "Claude Code")
	v.SetDefault("agent.LABEL", "agent")
	// Empty shell: $SHELL.
	v.SetDefault("terminal.SHELL", "")
	v.SetDefault("terminal.SCROLLBACK", 10000)
	v.SetDefault("terminal.TMUX_KEYS", false)
	v.SetDefault("terminal.CLOSE_ON_EXIT", true)
	// Lockable Plane projects ("project:<IDENTIFIER>") and modules
	// ("module:<id>"): hidden until the device owner unlocks them.
	// Nothing is locked until the user picks it in Settings → Security & privacy.
	v.SetDefault("privacy.LOCKED", []string{})
	v.SetDefault("privacy.AUTO_LOCK_MINUTES", 15)
	// Load a local model (Ollama, LM Studio) into memory when the user opens
	// something that's about to ask it.
	v.SetDefault("ai.PRELOAD", true)
	v.SetDefault("logs.ENABLED", false)
	// Page zoom for Relay's windows, set with ⌘/Ctrl + and -.
	v.SetDefault("appearance.ZOOM", 1.0)
	// Ask GitHub for a newer release when a release build starts.
	v.SetDefault("updates.CHECK", true)
	read()
	if err := v.Unmarshal(&cfg); err != nil {
		log.Panic("Could not unmarshall config. Err: ", err)
	}
	// Never log cfg itself: it holds secrets.
}

// read loads the settings file, if there is one.
func read() {
	err := v.ReadInConfig()
	// A missing file is fine: the user fills it in from Settings.
	var notFound viper.ConfigFileNotFoundError
	if err == nil || errors.As(err, &notFound) || errors.Is(err, os.ErrNotExist) {
		return
	}
	path := v.ConfigFileUsed()
	// The parser's message can quote the file, so it isn't logged.
	log.Println("config: could not read", path, "- Plane stays locked until it's fixed")
	SetUnreadable(true)
	// Kept in case the user replaces the file rather than mending it.
	if b, err := os.ReadFile(path); err == nil {
		if err := os.WriteFile(path+".unreadable", b, 0o600); err != nil {
			log.Println("config: could not keep a copy -", err)
		}
	}
}

// Path is the config file in use: ./config.toml when present (dev), otherwise
// the OS config dir (e.g. ~/Library/Application Support/relay/config.toml).
func Path() string {
	if _, err := os.Stat("config.toml"); err == nil {
		return "config.toml"
	}
	return filepath.Join(AppDir(), "config.toml")
}

// AppDir is Relay's directory in the OS app-storage location.
func AppDir() string {
	// RELAY_APP_DIR points a test copy at its own folder. Keychain entries
	// are still the user's: only files move.
	if dir := os.Getenv("RELAY_APP_DIR"); dir != "" {
		return dir
	}
	dir, err := os.UserConfigDir()
	if err != nil {
		dir = "."
	}
	return filepath.Join(dir, "relay")
}

func GetConfig() *Config {
	mu.RLock()
	defer mu.RUnlock()
	c := cfg
	return &c
}

// Override applies fn in memory only, without touching config.toml.
func Override(fn func(c *Config)) {
	mu.Lock()
	defer mu.Unlock()
	fn(&cfg)
}

// Update applies fn to a copy of the config and persists it: secrets to the
// keychain, the rest to Path().
func Update(fn func(c *Config)) error {
	writeMu.Lock()
	defer writeMu.Unlock()
	// Before any secret is changed.
	if err := Unreadable(); err != nil {
		return err
	}
	prev := *GetConfig()
	next := prev
	fn(&next)
	if err := storeSecrets(prev, next); err != nil {
		return err
	}
	if err := write(next); err != nil {
		return err
	}
	mu.Lock()
	cfg = next
	mu.Unlock()
	return nil
}

// write saves next to Path(). Caller holds writeMu.
func write(next Config) error {
	// The defaults in memory must not replace the user's settings.
	if err := Unreadable(); err != nil {
		return err
	}
	for _, s := range secrets {
		// Also overrides an env value, which must not reach the file either.
		v.Set(s.viperKey, fileValue(s, &next))
	}
	v.Set("plane.BASE_URL", next.Plane.BaseURL)
	v.Set("plane.APP_URL", next.Plane.AppURL)
	v.Set("plane.CLIENT_ID", next.Plane.ClientID)
	v.Set("buffer.CLIENT_ID", next.Buffer.ClientID)
	v.Set("plane.WORKSPACE", next.Plane.Workspace)
	v.Set("plane.REDIRECT_PORT", next.Plane.RedirectPort)
	v.Set("plane.SCOPE", next.Plane.Scope)
	v.Set("sync.INTERVAL_SECONDS", next.Sync.IntervalSeconds)
	v.Set("agent.NAME", next.Agent.Name)
	v.Set("agent.LABEL", next.Agent.Label)
	v.Set("terminal.SHELL", next.Terminal.Shell)
	v.Set("terminal.SCROLLBACK", next.Terminal.Scrollback)
	v.Set("terminal.TMUX_KEYS", next.Terminal.TmuxKeys)
	v.Set("terminal.CLOSE_ON_EXIT", next.Terminal.CloseOnExit)
	v.Set("privacy.LOCKED", next.Privacy.Locked)
	v.Set("privacy.AUTO_LOCK_MINUTES", next.Privacy.AutoLockMinutes)
	v.Set("ai.PROVIDER", next.AI.Provider)
	v.Set("ai.MODEL", next.AI.Model)
	v.Set("ai.ENDPOINTS", next.AI.Endpoints)
	v.Set("ai.PRIVATE", next.AI.Private)
	v.Set("ai.PRELOAD", next.AI.Preload)
	v.Set("ai.PROMPTS", next.AI.Prompts)
	v.Set("logs.ENABLED", next.Logs.Enabled)
	v.Set("logs.LEVELS", next.Logs.Levels)
	v.Set("onboarding.DONE", next.Onboarding.Done)
	v.Set("projects.ORDER", next.Projects.Order)
	v.Set("projects.COLORS", next.Projects.Colors)
	v.Set("projects.CAPTURE", next.Projects.Capture)
	v.Set("appearance.ZOOM", next.Appearance.Zoom)
	v.Set("planning.BUFFER", next.Planning.Buffer)
	v.Set("planning.BUFFER_ORG", next.Planning.BufferOrg)
	v.Set("updates.CHECK", next.Updates.Check)
	v.Set("updates.SEEN", next.Updates.Seen)
	v.Set("shiplog.REPO", next.ShipLog.Repo)
	path := Path()
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return err
	}
	return replace(path)
}

// replace writes the settings to a temporary file and renames it over path,
// so a crash or a full disk leaves the old file whole.
func replace(path string) error {
	// A linked config.toml stays a link.
	if target, err := filepath.EvalSymlinks(path); err == nil {
		path = target
	}
	// viper picks the format by the extension; CreateTemp makes it 0600.
	f, err := os.CreateTemp(filepath.Dir(path), ".config-*.toml")
	if err != nil {
		return err
	}
	tmp := f.Name()
	defer os.Remove(tmp) // gone already once renamed
	if err := f.Close(); err != nil {
		return err
	}
	if err := v.WriteConfigAs(tmp); err != nil {
		return err
	}
	if f, err = os.OpenFile(tmp, os.O_RDWR, 0o600); err != nil {
		return err
	}
	err = f.Sync()
	if cerr := f.Close(); err == nil {
		err = cerr
	}
	if err != nil {
		return err
	}
	return os.Rename(tmp, path)
}

type Config struct {
	DevTo struct {
		// APIKey lives in the keychain (secrets.go); here in memory only.
		APIKey string `mapstructure:"API_KEY"`
	}
	Buffer struct {
		// InsightsKey is an optional Buffer personal API key, used only to
		// read post metrics, which Buffer doesn't give OAuth apps. Keychain
		// only (secrets.go).
		InsightsKey string `mapstructure:"INSIGHTS_KEY"`
		// ClientID is the user's own Buffer OAuth app; empty means Relay's.
		ClientID string `mapstructure:"CLIENT_ID"`
		// ClientSecret is that app's optional secret. Keychain only.
		ClientSecret string `mapstructure:"CLIENT_SECRET"`
	}
	Plane struct {
		BaseURL string `mapstructure:"BASE_URL"`
		// AppURL is the web UI ("Open in Plane"); derived from BaseURL when empty.
		AppURL       string `mapstructure:"APP_URL"`
		ClientID     string `mapstructure:"CLIENT_ID"`
		ClientSecret string `mapstructure:"CLIENT_SECRET"` // keychain; in memory only
		// Workspace slug; normally discovered from the app installation.
		Workspace    string `mapstructure:"WORKSPACE"`
		RedirectPort int    `mapstructure:"REDIRECT_PORT"`
		Scope        string `mapstructure:"SCOPE"`
	}
	Sync struct {
		IntervalSeconds int `mapstructure:"INTERVAL_SECONDS"`
	}
	Agent struct {
		// Name is the Plane display name the agent comments as.
		Name string `mapstructure:"NAME"`
		// Label marks a work item as agent-handled.
		Label string `mapstructure:"LABEL"`
	}
	Terminal struct {
		// Shell for new sessions; empty uses $SHELL.
		Shell      string `mapstructure:"SHELL"`
		Scrollback int    `mapstructure:"SCROLLBACK"`
		// TmuxKeys reads prefix and bindings from the user's tmux config.
		TmuxKeys bool `mapstructure:"TMUX_KEYS"`
		// CloseOnExit removes a session whose shell exits (not one that
		// crashed). Read by the native app's terminal.
		CloseOnExit bool `mapstructure:"CLOSE_ON_EXIT"`
	}
	AI struct {
		// Provider and Model are used for summaries; keys live in the keychain.
		Provider string `mapstructure:"PROVIDER"`
		Model    string `mapstructure:"MODEL"`
		// Endpoints overrides a provider's base URL, keyed by provider ID.
		Endpoints map[string]string `mapstructure:"ENDPOINTS"`
		// Private marks cloud providers the user trusts with private projects,
		// keyed by provider ID. The value is the endpoint it was marked for,
		// so pointing the provider somewhere else drops the mark.
		Private map[string]string `mapstructure:"PRIVATE"`
		// Preload: warm a local model when a dialog that uses it opens.
		Preload bool `mapstructure:"PRELOAD"`
		// Prompts holds custom system prompts, keyed by prompt ID
		// (internal/ai/prompts.go). Missing means Relay's own.
		Prompts map[string]string `mapstructure:"PROMPTS"`
	}
	Logs struct {
		Enabled bool `mapstructure:"ENABLED"`
		// Levels maps a subsystem to its level, e.g. ai = "debug".
		Levels map[string]string `mapstructure:"LEVELS"`
	}
	Privacy struct {
		Locked          []string `mapstructure:"LOCKED"`
		AutoLockMinutes int      `mapstructure:"AUTO_LOCK_MINUTES"`
	}
	Onboarding struct {
		// Done is set once the setup guide is finished or dismissed.
		Done bool `mapstructure:"DONE"`
	}
	// Projects is how Plane projects are shown, keyed by project identifier.
	Projects struct {
		// Order lists identifiers in sidebar order; the rest follow by name.
		Order []string `mapstructure:"ORDER"`
		// Colors maps an identifier to a palette name (blue, purple, …).
		// TOML keys come back lowercased, so compare without case.
		Colors map[string]string `mapstructure:"COLORS"`
		// Capture is the project quick capture starts in; empty: the first.
		Capture string `mapstructure:"CAPTURE"`
	}
	Appearance struct {
		// Zoom is the page zoom of every Relay window; 1 is 100%.
		Zoom float64 `mapstructure:"ZOOM"`
	}
	// Planning puts a board backed by Buffer content items next to (or
	// instead of) Plane. Experimental: Buffer's content item API is.
	Planning struct {
		Buffer bool `mapstructure:"BUFFER"`
		// BufferOrg is the Buffer organization to plan in; empty: the first.
		BufferOrg string `mapstructure:"BUFFER_ORG"`
	}
	Updates struct {
		// Check: look for a newer GitHub release when Relay starts.
		Check bool `mapstructure:"CHECK"`
		// Seen is the last version whose changelog was shown, so What's
		// new appears once per update.
		Seen string `mapstructure:"SEEN"`
	}
	ShipLog struct {
		// Repo is the folder Ship last read commits from.
		Repo string `mapstructure:"REPO"`
	}
}
