package posts

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func TestSaveGetRoundTrip(t *testing.T) {
	s, err := NewStore(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	body := "Intro\n\n---\n\n## Heading\n\n<INSERT IMAGE HERE: diagram>\n"
	saved, err := s.Save(Post{Body: body, Meta: Meta{Title: "Hello: world", Tags: []string{"go", "wails"}, DevtoID: 42}})
	if err != nil {
		t.Fatal(err)
	}
	got, err := s.Get(saved.ID)
	if err != nil {
		t.Fatal(err)
	}
	if got.Body != body {
		t.Errorf("body = %q, want %q", got.Body, body)
	}
	if got.Title != "Hello: world" || got.DevtoID != 42 || strings.Join(got.Tags, ",") != "go,wails" {
		t.Errorf("meta = %+v", got.Meta)
	}
}

func TestGetWithoutFrontMatter(t *testing.T) {
	dir := t.TempDir()
	s, _ := NewStore(dir)
	if err := os.WriteFile(filepath.Join(dir, "plain.md"), []byte("# Just markdown\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	p, err := s.Get("plain")
	if err != nil {
		t.Fatal(err)
	}
	if p.Body != "# Just markdown\n" {
		t.Errorf("body = %q", p.Body)
	}
}

func TestRejectsPathTraversal(t *testing.T) {
	s, _ := NewStore(t.TempDir())
	for _, id := range []string{"../x", "a/b", "x.md", ""} {
		if _, err := s.Get(id); err == nil {
			t.Errorf("Get(%q) succeeded", id)
		}
	}
}

func TestPlaneItemsRoundTrip(t *testing.T) {
	s, err := NewStore(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	p, err := s.Save(Post{Meta: Meta{Title: "Linked", PlaneItems: []PlaneLink{{ProjectID: "p1", ItemID: "i1"}}}, Body: "x\n"})
	if err != nil {
		t.Fatal(err)
	}
	got, err := s.Get(p.ID)
	if err != nil || len(got.PlaneItems) != 1 || got.PlaneItems[0] != (PlaneLink{ProjectID: "p1", ItemID: "i1"}) {
		t.Fatalf("got %+v, %v", got.PlaneItems, err)
	}
}

// A post written by the native app's Rust plugin (native/crates/devto),
// which shares this folder: Go must read it as it was meant.
func TestReadsPostsFromTheRustPlugin(t *testing.T) {
	s := &Store{Dir: "testdata"}
	p, err := s.Get("from-rust")
	if err != nil {
		t.Fatal(err)
	}
	if p.Title != "Written by the Rust plugin" || len(p.Tags) != 2 || p.Tags[1] != "gpui" || p.AI != "assisted" || p.DevtoID != 42 {
		t.Fatalf("meta: %+v", p.Meta)
	}
	if p.SentAt.UTC().Format(time.RFC3339) != "2026-12-13T10:00:00Z" || p.UpdatedAt.IsZero() {
		t.Fatalf("times: sent %v updated %v", p.SentAt, p.UpdatedAt)
	}
	if len(p.Promotions) != 1 || p.Promotions[0].BufferID != "b1" || !p.Promotions[0].DueAt.IsZero() {
		t.Fatalf("promotions: %+v", p.Promotions)
	}
	if len(p.PlaneItems) != 1 || p.PlaneItems[0].ItemID != "i1" {
		t.Fatalf("plane items: %+v", p.PlaneItems)
	}
	if p.Body != "# From Rust\n\nText.\n" {
		t.Fatalf("body %q", p.Body)
	}
}
