package sockdir

import (
	"net"
	"os"
	"path/filepath"
	"runtime"
	"testing"
)

// listen makes the socket directory and listens on a socket in it, the way
// the core will for each plugin. The paths are kept short: AF_UNIX allows
// 108 bytes on Windows and Linux, 104 on macOS.
func listen(t *testing.T) (dir, sock string) {
	t.Helper()
	dir = filepath.Join(t.TempDir(), "s")
	if err := Make(dir); err != nil {
		t.Fatalf("Make: %v", err)
	}
	sock = filepath.Join(dir, "p.sock")
	l, err := net.Listen("unix", sock)
	if err != nil {
		t.Fatalf("listen on %s: %v", sock, err)
	}
	t.Cleanup(func() { l.Close() })
	go func() {
		for {
			c, err := l.Accept()
			if err != nil {
				return
			}
			c.Write([]byte("ok"))
			c.Close()
		}
	}()
	return dir, sock
}

func TestOwnerCanConnect(t *testing.T) {
	_, sock := listen(t)
	c, err := net.Dial("unix", sock)
	if err != nil {
		t.Fatalf("dial: %v", err)
	}
	defer c.Close()
	buf := make([]byte, 2)
	if _, err := c.Read(buf); err != nil || string(buf) != "ok" {
		t.Fatalf("read = %q, %v", buf, err)
	}
}

func TestMakeRefusesExisting(t *testing.T) {
	dir := t.TempDir()
	if err := Make(dir); err == nil {
		t.Fatal("Make on an existing directory succeeded; a stale directory's access list would be kept")
	}
}

func TestDirMode(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("Windows ignores mode bits; TestSocketDACL checks the access list")
	}
	dir, _ := listen(t)
	fi, err := os.Stat(dir)
	if err != nil {
		t.Fatal(err)
	}
	if m := fi.Mode().Perm(); m != 0o700 {
		t.Fatalf("directory mode = %o, want 700", m)
	}
}
