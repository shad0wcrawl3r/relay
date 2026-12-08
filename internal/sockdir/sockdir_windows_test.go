//go:build windows

package sockdir

import (
	"regexp"
	"strings"
	"testing"

	"golang.org/x/sys/windows"
)

// aces returns the trustee SIDs of a path's DACL entries, read back from
// Windows, and the DACL's SDDL for error messages.
func aces(t *testing.T, path string) (sids []string, dacl string) {
	t.Helper()
	sd, err := windows.GetNamedSecurityInfo(path, windows.SE_FILE_OBJECT, windows.DACL_SECURITY_INFORMATION)
	if err != nil {
		t.Fatalf("GetNamedSecurityInfo(%s): %v", path, err)
	}
	s := sd.String()
	i := strings.Index(s, "D:")
	if i < 0 {
		t.Fatalf("%s has no DACL (anyone may open it): %s", path, s)
	}
	dacl = s[i:]
	// An ACE is "(type;flags;rights;object;inherit object;trustee)".
	for _, m := range regexp.MustCompile(`\(([^)]*)\)`).FindAllStringSubmatch(dacl, -1) {
		f := strings.Split(m[1], ";")
		if len(f) < 6 {
			t.Fatalf("unexpected ACE %q in %s", m[1], dacl)
		}
		if f[0] != "A" {
			t.Fatalf("unexpected ACE type %q in %s", f[0], dacl)
		}
		sids = append(sids, f[5])
	}
	return sids, dacl
}

// TestSocketDACL is PS-1 on Windows (design/plugins.md §8.4): the socket file
// AF_UNIX creates must be open only to the current user and SYSTEM, with no
// entries inherited from the temp directory (Administrators, Users, …).
func TestSocketDACL(t *testing.T) {
	dir, sock := listen(t)
	u, err := windows.GetCurrentProcessToken().GetTokenUser()
	if err != nil {
		t.Fatal(err)
	}
	me := u.User.Sid.String()
	allowed := map[string]bool{me: true, "SY": true}

	for _, p := range []string{dir, sock} {
		sids, dacl := aces(t, p)
		t.Logf("%s: %s", p, dacl)
		// The directory must not inherit; the socket inherits from it.
		if p == dir && !strings.HasPrefix(dacl, "D:P") {
			t.Errorf("%s: DACL isn't protected, so it can inherit from its parent: %s", p, dacl)
		}
		hasMe := false
		for _, s := range sids {
			if !allowed[s] {
				t.Errorf("%s grants %s, want only the user and SYSTEM: %s", p, s, dacl)
			}
			hasMe = hasMe || s == me
		}
		if !hasMe {
			t.Errorf("%s doesn't grant the user (%s): %s", p, me, dacl)
		}
	}
}
