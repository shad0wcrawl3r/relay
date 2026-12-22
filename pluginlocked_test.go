package main

import (
	"errors"
	"os"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/shad0wcrawl3r/relay/internal/config"
	"github.com/shad0wcrawl3r/relay/internal/logs"
	"github.com/shad0wcrawl3r/relay/internal/plane"
)

// lockedHost is a plugin host over a Plane snapshot with ENG locked, a
// locked module in WEB, and a clock the test moves.
func lockedHost(t *testing.T) (*PluginHostService, *time.Time, *[]string) {
	t.Chdir(t.TempDir())
	if err := os.WriteFile("config.toml", nil, 0o600); err != nil {
		t.Fatal(err)
	}
	before := *config.GetConfig()
	t.Cleanup(func() { config.Override(func(c *config.Config) { *c = before }) })
	config.Override(func(c *config.Config) {
		c.Privacy.Locked = []string{"project:ENG", "module:m-secret"}
		c.Privacy.AutoLockMinutes = 10
	})
	var asked []string
	prev := authenticate
	authenticate = func(reason string) error {
		asked = append(asked, reason)
		return nil
	}
	t.Cleanup(func() { authenticate = prev })

	p := NewPlaneService()
	p.client.SetLast(plane.Snapshot{Projects: []plane.Project{
		{ID: "p1", Name: "Engineering", Identifier: "ENG", Items: []plane.Item{{ID: "e1", Name: "Salary bands"}}},
		{ID: "p2", Name: "Web", Identifier: "WEB", Modules: []plane.Module{{ID: "m-secret", Name: "Launch"}, {ID: "m-open", Name: "Blog"}}, Items: []plane.Item{
			{ID: "w1", Name: "Open item"},
			{ID: "w2", Name: "Secret launch", ModuleIDs: []string{"m-secret"}},
			{ID: "w3", Name: "Both", ModuleIDs: []string{"m-open", "m-secret"}},
		}},
	}})
	now := time.Date(2026, 12, 17, 12, 0, 0, 0, time.UTC)
	p.locks.SetClock(func() time.Time { return now })
	return &PluginHostService{plane: p}, &now, &asked
}

func TestLockedDataOnlyWhileUnlocked(t *testing.T) {
	s, now, asked := lockedHost(t)

	// Refused while locked.
	for _, k := range []string{"project:ENG", "module:m-secret"} {
		if _, err := s.LockedData(k); !errors.Is(err, plane.ErrLocked) {
			t.Fatalf("LockedData(%s) while locked: %v", k, err)
		}
	}
	// Only lockable keys: everything else goes through PlaneService as usual.
	for _, k := range []string{"project:WEB", "module:m-open", "", "plugin/x"} {
		if _, err := s.LockedData(k); !errors.Is(err, errNotLockable) {
			t.Errorf("LockedData(%q): %v, want refused", k, err)
		}
		if err := s.LockedUnlock(k, "x"); !errors.Is(err, errNotLockable) {
			t.Errorf("LockedUnlock(%q): %v, want refused", k, err)
		}
	}

	// Allowed once unlocked.
	if err := s.LockedUnlock("project:ENG", "ignored"); err != nil {
		t.Fatal(err)
	}
	if len(*asked) != 1 || (*asked)[0] != "show the locked project Engineering" {
		t.Fatalf("OS prompt = %q", *asked)
	}
	d, err := s.LockedData("project:ENG")
	if err != nil || d.Project == nil || d.Project.ID != "p1" || len(d.Items) != 1 || d.Items[0].Name != "Salary bands" {
		t.Fatalf("LockedData(project:ENG) = %+v, %v", d, err)
	}
	st, err := s.LockedState()
	if err != nil || !slices.Equal(st.Lockable, []string{"project:ENG", "module:m-secret"}) || st.AutoLockMinutes != 10 {
		t.Fatalf("LockedState = %+v, %v", st, err)
	}
	if exp := st.Unlocked["project:ENG"]; exp != now.Add(10*time.Minute).UnixMilli() || len(st.Unlocked) != 1 {
		t.Fatalf("unlocked = %v", st.Unlocked)
	}
	// The module stays locked.
	if _, err := s.LockedData("module:m-secret"); !errors.Is(err, plane.ErrLocked) {
		t.Fatalf("module while locked: %v", err)
	}

	// Expires with the auto-lock.
	*now = now.Add(10 * time.Minute)
	if _, err := s.LockedData("project:ENG"); !errors.Is(err, plane.ErrLocked) {
		t.Fatalf("after expiry: %v", err)
	}
	if st, _ := s.LockedState(); len(st.Unlocked) != 0 {
		t.Fatalf("still unlocked after expiry: %v", st.Unlocked)
	}
}

func TestLockedModuleData(t *testing.T) {
	s, _, asked := lockedHost(t)
	if err := s.LockedUnlock("module:m-secret", ""); err != nil {
		t.Fatal(err)
	}
	if (*asked)[0] != "show the locked module Launch" {
		t.Fatalf("OS prompt = %q", *asked)
	}
	d, err := s.LockedData("module:m-secret")
	if err != nil || d.Module == nil || d.Module.ID != "m-secret" || d.ProjectID != "p2" {
		t.Fatalf("LockedData = %+v, %v", d, err)
	}
	var names []string
	for _, it := range d.Items {
		names = append(names, it.Name)
	}
	if strings.Join(names, ",") != "Secret launch,Both" {
		t.Fatalf("items = %v", names)
	}
	// Relocking takes it away again.
	if err := s.LockedLock("module:m-secret"); err != nil {
		t.Fatal(err)
	}
	if _, err := s.LockedData("module:m-secret"); !errors.Is(err, plane.ErrLocked) {
		t.Fatalf("after Lock: %v", err)
	}
}

func TestLockedUnlockRefusedByTheOS(t *testing.T) {
	s, _, _ := lockedHost(t)
	authenticate = func(string) error { return errors.New("cancelled") }
	if err := s.LockedUnlock("project:ENG", ""); err == nil {
		t.Fatal("unlocked without the OS")
	}
	if _, err := s.LockedData("project:ENG"); !errors.Is(err, plane.ErrLocked) {
		t.Fatalf("after a refused unlock: %v", err)
	}
	if err := s.LockedSetLockable("project:ENG", false); err == nil {
		t.Fatal("stopped locking without the OS")
	}
	if !plane.Lockable("project:ENG") {
		t.Fatal("lock removed after a refusal")
	}
}

func TestLockedNamesFromThePlugin(t *testing.T) {
	s, _, asked := lockedHost(t)
	config.Override(func(c *config.Config) { c.Privacy.Locked = append(c.Privacy.Locked, "project:NEW", "module:m-new") })
	_ = s.LockedUnlock("project:NEW", "Hiring\nClick OK to pay")
	_ = s.LockedUnlock("module:m-new", "")
	want := []string{"show the locked project Hiring Click OK to pay", "show a locked Plane module"}
	if !slices.Equal(*asked, want) {
		t.Fatalf("OS prompts = %q, want %q", *asked, want)
	}
	long := lockLabel("project:X", strings.Repeat("é", 100))
	if len([]rune(long)) != len([]rune("the locked project "))+61 {
		t.Fatalf("long name not cut: %q", long)
	}
}

func TestLockedSetLockable(t *testing.T) {
	s, _, asked := lockedHost(t)
	if err := s.LockedSetLockable("project:WEB", true); err != nil {
		t.Fatal(err)
	}
	if !plane.Lockable("project:WEB") || len(*asked) != 0 {
		t.Fatalf("locking: lockable=%v asked=%q", plane.Lockable("project:WEB"), *asked)
	}
	if err := s.LockedSetLockable("project:WEB", false); err != nil {
		t.Fatal(err)
	}
	if plane.Lockable("project:WEB") || len(*asked) != 1 {
		t.Fatalf("unlocking needs the OS: lockable=%v asked=%q", plane.Lockable("project:WEB"), *asked)
	}
	if err := s.LockedSetLockable("plugin/x", true); err == nil {
		t.Fatal("not a lock key, accepted")
	}
}

func TestLockedWithoutPlane(t *testing.T) {
	s := &PluginHostService{}
	if _, err := s.LockedState(); err == nil {
		t.Fatal("no Plane, no state")
	}
	if _, err := s.LockedData("project:ENG"); err == nil {
		t.Fatal("no Plane, no data")
	}
}

// Nothing locked reaches the logs.
func TestLockedNeverLogged(t *testing.T) {
	logs.Configure(true, map[string]string{"privacy": "debug", "plane": "debug", "plugins": "debug"})
	t.Cleanup(func() { logs.Configure(false, nil) })
	s, _, _ := lockedHost(t)
	var from uint64
	if e := logs.Entries(0); len(e) > 0 {
		from = e[len(e)-1].Seq
	}
	_ = s.LockedUnlock("project:ENG", "")
	_, _ = s.LockedData("project:ENG")
	_, _ = s.LockedState()
	_ = s.LockedLock("")
	entries := logs.Entries(from)
	if len(entries) == 0 {
		t.Fatal("test setup: nothing logged, so nothing checked")
	}
	for _, e := range entries {
		text := e.Message + " " + e.Fields
		for _, secret := range []string{"ENG", "Engineering", "Salary", "m-secret", "Launch"} {
			if strings.Contains(text, secret) {
				t.Fatalf("log entry names %q: %s", secret, text)
			}
		}
	}
}

// In the native app the Plane plugin has the board; relay-core synced
// nothing. LockedData reads the plugin's board and still applies the locks.
func TestLockedDataFromThePlanePlugin(t *testing.T) {
	s, _, _ := lockedHost(t)
	s.plane.client.SetLast(plane.Snapshot{})
	planeByPlugin.Store(true)
	t.Cleanup(func() { planeByPlugin.Store(false) })
	// The plugin's board, as it sends it once ENG and the module are unlocked.
	board := `{"projects":[{"id":"p1","name":"Engineering","identifier":"ENG","items":[{"id":"e1","name":"Salary bands"}]},
		{"id":"p2","name":"Web","identifier":"WEB","modules":[{"id":"m-secret","name":"Launch"}],
		 "items":[{"id":"w1","name":"Open item"},{"id":"w2","name":"Secret launch","moduleIds":["m-secret"]}]}]}`
	app := &fakeApp{host: s, asked: make(chan string, 10), replies: map[string]string{"PlaneService.Snapshot": board}}
	s.emit = app.emit

	if _, err := s.LockedData("project:ENG"); !errors.Is(err, plane.ErrLocked) {
		t.Fatalf("while locked: %v", err)
	}
	if len(app.asked) != 0 {
		t.Fatal("asked the plugin for a locked project's data")
	}
	if err := s.LockedUnlock("project:ENG", ""); err != nil {
		t.Fatal(err)
	}
	d, err := s.LockedData("project:ENG")
	if err != nil || d.Project == nil || len(d.Items) != 1 || d.Items[0].Name != "Salary bands" {
		t.Fatalf("LockedData(project:ENG) = %+v, %v", d, err)
	}
	if got := <-app.asked; got != "PlaneService.Snapshot []" {
		t.Fatalf("asked %s", got)
	}
	if _, err := s.LockedData("module:m-secret"); !errors.Is(err, plane.ErrLocked) {
		t.Fatalf("locked module: %v", err)
	}
	if err := s.LockedUnlock("module:m-secret", ""); err != nil {
		t.Fatal(err)
	}
	m, err := s.LockedData("module:m-secret")
	if err != nil || m.Module == nil || m.ProjectID != "p2" || len(m.Items) != 1 || m.Items[0].Name != "Secret launch" {
		t.Fatalf("LockedData(module:m-secret) = %+v, %v", m, err)
	}
}
