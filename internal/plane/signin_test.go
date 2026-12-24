package plane

import (
	"context"
	"fmt"
	"net"
	"net/http"
	"net/http/httptest"
	"net/url"
	"testing"

	"github.com/shad0wcrawl3r/relay/internal/config"
	"github.com/zalando/go-keyring"
)

func TestSignInIgnoresOtherCallbacks(t *testing.T) {
	keyring.MockInit()
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/auth/o/token/" {
			fmt.Fprint(w, `{"access_token":"bot","expires_in":3600}`)
			return
		}
		fmt.Fprint(w, `[{"id":"mine","workspace_detail":{"slug":"acme"}}]`)
	}))
	defer srv.Close()
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	port := ln.Addr().(*net.TCPAddr).Port
	ln.Close()
	config.Override(func(c *config.Config) {
		c.Plane.BaseURL, c.Plane.RedirectPort = srv.URL, port
		c.Plane.ClientID, c.Plane.ClientSecret = "id", "secret"
		c.Plane.Workspace = ""
	})

	tok, err := (&auth{}).authorize(context.Background(), func(consent string) {
		u, err := url.Parse(consent)
		if err != nil {
			t.Error(err)
			return
		}
		state := u.Query().Get("state")
		go func() {
			for _, q := range []string{"app_installation_id=evil&state=forged", "", "error=x", "app_installation_id=mine&state=" + state} {
				res, err := http.Get(fmt.Sprintf("http://127.0.0.1:%d/oauth/callback?%s", port, q))
				if err != nil {
					return
				}
				res.Body.Close()
			}
		}()
	})
	if err != nil || tok.InstallationID != "mine" {
		t.Fatalf("tok=%+v err=%v", tok, err)
	}
}
