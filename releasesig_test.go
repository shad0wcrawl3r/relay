package main

import (
	"context"
	"crypto/rand"
	"crypto/sha256"
	"encoding/base64"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"strings"
	"testing"

	"github.com/cloudflare/circl/sign/slhdsa"
)

// A signature made by minisign 2 itself, with a throwaway key.
func TestVerifyMinisignReadsMinisignsSignatures(t *testing.T) {
	read := func(name string) string {
		b, err := os.ReadFile("testdata/minisign/" + name)
		if err != nil {
			t.Fatal(err)
		}
		return string(b)
	}
	data, sig, pub := read("index.json"), read("index.json.minisig"), read("throwaway.pub")
	comment, err := verifyMinisign(pub, []byte(data), sig)
	if err != nil || comment != "relay plugin index 3" {
		t.Fatalf("comment %q, err %v", comment, err)
	}
	if _, err := verifyMinisign(pub, []byte(data+" "), sig); err == nil {
		t.Error("changed file accepted")
	}
	if _, err := verifyMinisign(pub, []byte(data), strings.Replace(sig, "index 3", "index 9", 1)); err == nil {
		t.Error("changed comment accepted")
	}
	if _, err := verifyMinisign(releaseKey, []byte(data), sig); err == nil {
		t.Error("another key's signature accepted")
	}
}

func TestReleaseKeyIsBuiltIn(t *testing.T) {
	lines := strings.Split(strings.TrimSpace(releaseKey), "\n")
	if _, key, err := minisignLine(lines[len(lines)-1]); err != nil || len(key) != 32 {
		t.Fatalf("build/relay-release.pub: %d bytes, %v", len(key), err)
	}
}

func TestUpdateNeedsASignedChecksumList(t *testing.T) {
	pub, priv, err := slhdsa.GenerateKey(rand.Reader, slhdsa.SHA2_128s)
	if err != nil {
		t.Fatal(err)
	}
	keyID := "12345678"
	line := func(body []byte) string {
		return base64.StdEncoding.EncodeToString(append([]byte("SL"+keyID), body...))
	}
	raw, _ := pub.MarshalBinary()
	old := releaseKey
	releaseKey = "untrusted comment: test\n" + line(raw) + "\n"
	t.Cleanup(func() { releaseKey = old })

	app := "new relay"
	sums := fmt.Sprintf("%x  relay.exe\n", sha256.Sum256([]byte(app)))
	sign := func(comment string) string {
		digest := sha256.Sum256([]byte(sums))
		sig, err := slhdsa.SignDeterministic(&priv, slhdsa.NewMessage(append(digest[:], comment...)), []byte("minisign"))
		if err != nil {
			t.Fatal(err)
		}
		return "untrusted comment: test\n" + line(sig) + "\ntrusted comment: " + comment + "\n"
	}
	good := sign("Relay v1.2.3 SHA256SUMS")

	for _, c := range []struct {
		name  string
		files map[string]string
		ok    bool
	}{
		{"signed", map[string]string{"relay.exe": app, "SHA256SUMS": sums, "SHA256SUMS.minisig": good}, true},
		{"no signature", map[string]string{"relay.exe": app, "SHA256SUMS": sums}, false},
		{"replaced list", map[string]string{"relay.exe": "evil", "SHA256SUMS": fmt.Sprintf("%x  relay.exe\n", sha256.Sum256([]byte("evil"))), "SHA256SUMS.minisig": good}, false},
		{"another version's", map[string]string{"relay.exe": app, "SHA256SUMS": sums, "SHA256SUMS.minisig": sign("Relay v1.0.0 SHA256SUMS")}, false},
		{"replaced file", map[string]string{"relay.exe": "evil", "SHA256SUMS": sums, "SHA256SUMS.minisig": good}, false},
	} {
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			fmt.Fprint(w, c.files[strings.TrimPrefix(r.URL.Path, "/")])
		}))
		assets := map[string]ghAsset{}
		for name := range c.files {
			assets[name] = ghAsset{Name: name, URL: srv.URL + "/" + name}
		}
		_, err := NewUpdateService().fetchVerified(context.Background(), assets, assets["relay.exe"], "1.2.3", t.TempDir())
		if (err == nil) != c.ok {
			t.Errorf("%s: err = %v", c.name, err)
		}
		srv.Close()
	}
}
