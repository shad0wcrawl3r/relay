package vault

import (
	"bytes"
	"errors"
	"os"
	"path/filepath"
	"runtime"
	"testing"

	"github.com/shad0wcrawl3r/relay/internal/keychain"
	"github.com/zalando/go-keyring"
)

func TestRoundTrip(t *testing.T) {
	keyring.MockInit()
	Reset()
	dir := t.TempDir()
	p := filepath.Join(dir, "cache.json")
	secret := []byte(`{"project":"TEACH","item":"thesis draft"}`)
	if err := WriteFile(p, secret); err != nil {
		t.Fatal(err)
	}
	raw, _ := os.ReadFile(p)
	if bytes.Contains(raw, []byte("TEACH")) || bytes.Contains(raw, []byte("thesis")) {
		t.Fatal("plaintext on disk")
	}
	if st, _ := os.Stat(p); st.Mode().Perm() != 0o600 {
		t.Errorf("mode %v", st.Mode().Perm())
	}
	got, err := ReadFile(p)
	if err != nil || !bytes.Equal(got, secret) {
		t.Fatalf("got %q err %v", got, err)
	}

	// A sealed file renamed to another purpose doesn't open.
	other := filepath.Join(dir, "layout.json")
	os.WriteFile(other, raw, 0o600)
	if _, err := ReadFile(other); err == nil {
		t.Error("label not enforced")
	}
	// Plaintext from older versions is reported, not misparsed.
	os.WriteFile(p, []byte(`{}`), 0o600)
	if _, err := ReadFile(p); err != ErrNotSealed {
		t.Errorf("plaintext: %v", err)
	}
	// Tampering is detected.
	raw[len(raw)-1] ^= 1
	os.WriteFile(p, raw, 0o600)
	if _, err := ReadFile(p); err == nil {
		t.Error("tampering not detected")
	}
}

func TestKeyPersistsInKeychain(t *testing.T) {
	keyring.MockInit()
	Reset()
	a, err := Seal([]byte("x"), "l")
	if err != nil {
		t.Fatal(err)
	}
	Reset() // a new process: key must come back from the keychain
	if pt, err := Open(a, "l"); err != nil || string(pt) != "x" {
		t.Fatalf("%q %v", pt, err)
	}
}

// Linux, one launch without the Secret Service: no second key.
func TestUnreachableKeychainMakesNoSecondKey(t *testing.T) {
	if runtime.GOOS != "linux" {
		t.Skip("the fallback file is Linux only")
	}
	app, data := t.TempDir(), t.TempDir()
	t.Setenv("RELAY_APP_DIR", app)
	t.Setenv("XDG_DATA_HOME", data)
	keyring.MockInit()
	Reset()
	t.Cleanup(func() { keyring.MockInit(); Reset() })
	p := filepath.Join(app, "cache.json")
	if err := WriteFile(p, []byte("original")); err != nil {
		t.Fatal(err)
	}

	keyring.MockInitWithError(errors.New("The name org.freedesktop.secrets was not provided by any .service files"))
	Reset()
	if err := WriteFile(p, []byte("replaced")); err == nil {
		t.Fatal("wrote with a second key")
	}
	if _, err := os.Stat(keychain.Path()); !os.IsNotExist(err) {
		t.Fatal("a new key went to the fallback file")
	}

	// A machine with no keychain at all has nothing sealed yet: it starts.
	t.Setenv("RELAY_APP_DIR", t.TempDir())
	Reset()
	if err := WriteFile(filepath.Join(os.Getenv("RELAY_APP_DIR"), "cache.json"), []byte("first")); err != nil {
		t.Fatal(err)
	}
}
