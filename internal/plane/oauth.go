package plane

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"html"
	"io"
	"log"
	"net"
	"net/http"
	"net/url"
	"strings"
	"sync"
	"time"

	"github.com/shad0wcrawl3r/relay/internal/config"
	"github.com/shad0wcrawl3r/relay/internal/keychain"
	"github.com/shad0wcrawl3r/relay/internal/logs"
)

const keyringService = "relay"
const keyringUser = KeychainAccount

// KeychainAccount is the keychain entry of the Plane sign-in, shared with
// the native app's Plane plugin (its secret-rw grant).
const KeychainAccount = "plane-oauth"

// Token is the bot token for Relay's Plane app installation. It lives in
// the OS keychain, never in config.toml.
type Token struct {
	AccessToken    string    `json:"access_token"`
	RefreshToken   string    `json:"refresh_token"`
	Expiry         time.Time `json:"expiry"`
	Workspace      string    `json:"workspace"`
	InstallationID string    `json:"installation_id"`
}

type tokenResponse struct {
	AccessToken  string `json:"access_token"`
	RefreshToken string `json:"refresh_token"`
	ExpiresIn    int    `json:"expires_in"`
	Error        string `json:"error"`
	ErrorDesc    string `json:"error_description"`
}

var ErrNotConnected = errors.New("plane: not connected")

type auth struct {
	mu    sync.Mutex
	token *Token
}

func (a *auth) load() (*Token, error) {
	a.mu.Lock()
	defer a.mu.Unlock()
	if a.token != nil {
		return a.token, nil
	}
	raw, err := keychain.Get(keyringService, keyringUser)
	if err != nil {
		return nil, ErrNotConnected
	}
	var t Token
	if err := json.Unmarshal([]byte(raw), &t); err != nil {
		return nil, ErrNotConnected
	}
	a.token = &t
	return a.token, nil
}

// reread loads the keychain's token, replacing the one held, or returns
// nil when there's none.
func (a *auth) reread() *Token {
	raw, err := keychain.Get(keyringService, keyringUser)
	if err != nil {
		return nil
	}
	var t Token
	if json.Unmarshal([]byte(raw), &t) != nil || t.AccessToken == "" {
		return nil
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	a.token = &t
	return &t
}

func (a *auth) store(t *Token) error {
	raw, err := json.Marshal(t)
	if err != nil {
		return err
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	a.token = t
	return keychain.Set(keyringService, keyringUser, string(raw))
}

func (a *auth) clear() error {
	a.mu.Lock()
	defer a.mu.Unlock()
	a.token = nil
	err := keychain.Delete(keyringService, keyringUser)
	if errors.Is(err, keychain.ErrNotFound) {
		return nil
	}
	return err
}

func redirectURI(cfg *config.Config) string {
	return fmt.Sprintf("http://127.0.0.1:%d/oauth/callback", cfg.Plane.RedirectPort)
}

func baseURL(cfg *config.Config) string {
	return strings.TrimRight(cfg.Plane.BaseURL, "/")
}

// authorize runs Plane's app-installation flow: it opens authorize-app,
// waits on a loopback listener for the redirect carrying
// app_installation_id, then mints a bot token for that installation. The
// redirect's code is not used; the authorization_code grant is refused for
// this app (unauthorized_client).
func (a *auth) authorize(ctx context.Context, openURL func(string)) (*Token, error) {
	cfg := config.GetConfig()
	if cfg.Plane.ClientID == "" || cfg.Plane.ClientSecret == "" {
		return nil, errors.New("set the Plane client ID and secret in Settings first")
	}
	state := randomHex(16)
	ln, err := net.Listen("tcp", fmt.Sprintf("127.0.0.1:%d", cfg.Plane.RedirectPort))
	if err != nil {
		return nil, fmt.Errorf("could not listen for the OAuth redirect on port %d: %w", cfg.Plane.RedirectPort, err)
	}

	type result struct {
		installation string
		err          error
	}
	done := make(chan result, 1)
	mux := http.NewServeMux()
	mux.HandleFunc("/oauth/callback", func(w http.ResponseWriter, r *http.Request) {
		if debugHTTP() {
			log.Printf("plane <<< OAuth redirect: %s", r.URL.String())
		}
		q := r.URL.Query()
		// Any page or local program can reach this port: what isn't Plane's
		// answer to this sign-in doesn't end the wait. Plane may not echo
		// state on installs.
		if got := q.Get("state"); (got != "" && got != state) || (got == "" && strings.TrimSpace(q.Get("app_installation_id")) == "") {
			http.Error(w, "not this sign-in", http.StatusBadRequest)
			return
		}
		res := result{installation: strings.TrimSpace(q.Get("app_installation_id"))}
		switch {
		case q.Get("error") != "":
			msg := q.Get("error")
			if d := q.Get("error_description"); d != "" {
				msg += ": " + d
			}
			res.err = fmt.Errorf("Plane refused the request (%s)", msg)
		case res.installation == "":
			res.err = errors.New("no app_installation_id in redirect")
		}
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		if res.err != nil {
			fmt.Fprint(w, callbackPage("Relay couldn't connect to Plane", html.EscapeString(res.err.Error())+"<br>You can close this tab and try again from Relay."))
		} else {
			fmt.Fprint(w, callbackPage("Relay is connected to Plane", "You can close this tab and return to Relay."))
		}
		select {
		case done <- res:
		default:
		}
	})
	srv := &http.Server{Handler: mux, ReadHeaderTimeout: 10 * time.Second}
	go srv.Serve(ln)
	defer srv.Close()

	q := url.Values{
		"client_id":     {cfg.Plane.ClientID},
		"response_type": {"code"},
		"redirect_uri":  {redirectURI(cfg)},
		"state":         {state},
	}
	if cfg.Plane.Scope != "" {
		q.Set("scope", cfg.Plane.Scope)
	}
	// Not secret, and the first thing to compare when Plane answers 400.
	logs.For("plane").Info("opening consent page", "redirect_uri", redirectURI(cfg), "scope", cfg.Plane.Scope)
	consent := baseURL(cfg) + "/auth/o/authorize-app/?" + q.Encode()
	if debugHTTP() {
		log.Printf("plane >>> consent URL: %s", consent)
	}
	openURL(consent)

	ctx, cancel := context.WithTimeout(ctx, 5*time.Minute)
	defer cancel()
	var res result
	select {
	case res = <-done:
	case <-ctx.Done():
		return nil, errors.New("timed out waiting for Plane authorization")
	}
	if res.err != nil {
		return nil, res.err
	}

	tok, err := botToken(ctx, cfg, res.installation)
	if err != nil {
		return nil, err
	}
	slug, _, err := installation(ctx, cfg, tok.AccessToken, res.installation)
	if err != nil {
		return nil, fmt.Errorf("got a bot token, but couldn't verify the installation: %w", err)
	}
	tok.Workspace = slug
	if cfg.Plane.Workspace != "" {
		tok.Workspace = cfg.Plane.Workspace
	}
	if err := a.store(tok); err != nil {
		return nil, fmt.Errorf("could not save token to the keychain: %w", err)
	}
	return tok, nil
}

// valid returns a non-expired token, re-minting it when needed.
func (a *auth) valid(ctx context.Context) (*Token, error) {
	t, err := a.load()
	if err != nil {
		return nil, err
	}
	if t.Expiry.IsZero() || time.Until(t.Expiry) > time.Minute {
		return t, nil
	}
	return a.refresh(ctx, t)
}

// refresh mints a fresh bot token for the stored installation. Bot tokens
// carry no refresh token; client_credentials is repeatable. Another copy of
// Relay (the native app, a test copy) shares the keychain entry, and
// minting replaces the token it holds; so the keychain is read first, and a
// newer token there is used rather than minting one that would knock the
// other copy out in turn.
func (a *auth) refresh(ctx context.Context, t *Token) (*Token, error) {
	if stored := a.reread(); stored != nil && stored.AccessToken != t.AccessToken &&
		(stored.Expiry.IsZero() || time.Until(stored.Expiry) > time.Minute) {
		return stored, nil
	}
	if t.InstallationID == "" {
		return nil, ErrNotConnected
	}
	next, err := botToken(ctx, config.GetConfig(), t.InstallationID)
	if err != nil {
		return nil, fmt.Errorf("%w: refresh failed: %v", ErrNotConnected, err)
	}
	next.Workspace = t.Workspace
	if err := a.store(next); err != nil {
		return nil, err
	}
	return next, nil
}

// botToken requests a client_credentials token for an app installation,
// the way Plane's docs and SDKs send it: raw client_id:secret as HTTP Basic, and
// grant_type, app_installation_id and scope in the form.
func botToken(ctx context.Context, cfg *config.Config, installationID string) (*Token, error) {
	grant := url.Values{
		"grant_type":          {"client_credentials"},
		"app_installation_id": {installationID},
	}
	if cfg.Plane.Scope != "" {
		grant.Set("scope", cfg.Plane.Scope)
	}
	tok, err := tokenRequest(ctx, cfg, grant, func(req *http.Request, _ url.Values) {
		req.SetBasicAuth(strings.TrimSpace(cfg.Plane.ClientID), strings.TrimSpace(cfg.Plane.ClientSecret))
	})
	if err != nil {
		return nil, err
	}
	tok.InstallationID = installationID
	return tok, nil
}

type tokenError struct {
	status, code, desc string
}

func (e *tokenError) Error() string {
	if e.desc != "" {
		return fmt.Sprintf("token request failed: %s (%s)", e.desc, e.code)
	}
	return fmt.Sprintf("token request failed: %s %s", e.status, e.code)
}

func tokenRequest(ctx context.Context, cfg *config.Config, grant url.Values, authn func(*http.Request, url.Values)) (*Token, error) {
	form := url.Values{}
	for k, v := range grant {
		form[k] = v
	}
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, baseURL(cfg)+"/auth/o/token/", nil)
	if err != nil {
		return nil, err
	}
	authn(req, form)
	body := form.Encode()
	req.Body = io.NopCloser(strings.NewReader(body))
	req.ContentLength = int64(len(body))
	req.Header.Set("Content-Type", "application/x-www-form-urlencoded")
	req.Header.Set("Accept", "application/json")
	resp, err := httpClient.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	var tr tokenResponse
	if err := json.NewDecoder(resp.Body).Decode(&tr); err != nil {
		return nil, &tokenError{status: resp.Status}
	}
	if resp.StatusCode >= 300 || tr.AccessToken == "" {
		return nil, &tokenError{status: resp.Status, code: tr.Error, desc: tr.ErrorDesc}
	}
	t := &Token{AccessToken: tr.AccessToken, RefreshToken: tr.RefreshToken}
	if tr.ExpiresIn > 0 {
		t.Expiry = time.Now().Add(time.Duration(tr.ExpiresIn) * time.Second)
	}
	return t, nil
}

// installation returns the workspace slug and installation id for the app
// installation visible to the token.
func installation(ctx context.Context, cfg *config.Config, access, installationID string) (slug, id string, err error) {
	endpoint := baseURL(cfg) + "/auth/o/app-installation/"
	if installationID != "" {
		endpoint += "?id=" + url.QueryEscape(installationID)
	}
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, endpoint, nil)
	if err != nil {
		return "", "", err
	}
	req.Header.Set("Authorization", "Bearer "+access)
	req.Header.Set("Accept", "application/json")
	resp, err := httpClient.Do(req)
	if err != nil {
		return "", "", err
	}
	defer resp.Body.Close()
	if resp.StatusCode >= 300 {
		return "", "", fmt.Errorf("app-installation: %s", resp.Status)
	}
	var body json.RawMessage
	if err := json.NewDecoder(resp.Body).Decode(&body); err != nil {
		return "", "", err
	}
	type inst struct {
		ID              string `json:"id"`
		WorkspaceDetail struct {
			Slug string `json:"slug"`
		} `json:"workspace_detail"`
	}
	// Documented as a list; accept a single object too.
	var many []inst
	if json.Unmarshal(body, &many) == nil && len(many) > 0 && many[0].WorkspaceDetail.Slug != "" {
		return many[0].WorkspaceDetail.Slug, many[0].ID, nil
	}
	var one inst
	if json.Unmarshal(body, &one) == nil && one.WorkspaceDetail.Slug != "" {
		return one.WorkspaceDetail.Slug, one.ID, nil
	}
	return "", "", errors.New("app-installation: no workspace in response")
}

func randomHex(n int) string {
	b := make([]byte, n)
	_, _ = rand.Read(b)
	return hex.EncodeToString(b)
}

func callbackPage(title, body string) string {
	return `<!doctype html><meta charset="utf-8"><title>Relay</title>` +
		`<body style="margin:0;height:100vh;display:grid;place-items:center;background:#09090b;color:#e4e4e7;font-family:system-ui,sans-serif">` +
		`<div style="text-align:center"><h1 style="font-size:18px;font-weight:600;color:#fafafa">` + title + `</h1>` +
		`<p style="color:#a1a1aa;font-size:14px">` + body + `</p></div></body>`
}
