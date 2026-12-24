package config

import (
	"errors"
	"os"
	"testing"
)

func TestUnreadableFileIsNeverOverwritten(t *testing.T) {
	t.Chdir(t.TempDir())
	broken := "[privacy]\nLOCKED = ['project:SECRET']\n[agent]\nNAME = \"unterminated\n"
	if err := os.WriteFile("config.toml", []byte(broken), 0o600); err != nil {
		t.Fatal(err)
	}
	old := v.ConfigFileUsed()
	v.SetConfigFile("config.toml")
	t.Cleanup(func() { v.SetConfigFile(old); SetUnreadable(false) })
	read()
	if Unreadable() == nil {
		t.Fatal("a file that doesn't parse reads as fine")
	}
	if err := Update(func(c *Config) { c.Agent.Name = "x" }); !errors.Is(err, ErrUnreadable) {
		t.Fatalf("Update = %v", err)
	}
	for _, path := range []string{"config.toml", "config.toml.unreadable"} {
		if b, err := os.ReadFile(path); err != nil || string(b) != broken {
			t.Errorf("%s = %q, %v", path, b, err)
		}
	}
}

func TestSaveReplacesTheFileWhole(t *testing.T) {
	t.Chdir(t.TempDir())
	if err := os.WriteFile("config.toml", nil, 0o600); err != nil {
		t.Fatal(err)
	}
	before, _ := os.Stat("config.toml")
	if err := Update(func(c *Config) { c.Agent.Name = "x" }); err != nil {
		t.Fatal(err)
	}
	after, err := os.Stat("config.toml")
	if err != nil || os.SameFile(before, after) || after.Mode().Perm() != 0o600 {
		t.Fatalf("rewritten in place, or wrong mode: %v %v", after.Mode(), err)
	}
	if left, _ := os.ReadDir("."); len(left) != 1 {
		t.Errorf("temporary files left: %v", left)
	}
}
