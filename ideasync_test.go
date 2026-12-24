package main

import (
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/shad0wcrawl3r/relay/internal/vault"
	"github.com/zalando/go-keyring"
)

func TestIdeaToItemNamesAndEscapes(t *testing.T) {
	name, desc := ideaToItem("", "First line <b>\nsecond\n\nNext para & more")
	if name != "First line <b>" {
		t.Errorf("name = %q", name)
	}
	if !strings.Contains(desc, "<p>First line &lt;b&gt;<br>second</p><p>Next para &amp; more</p>") || !strings.Contains(desc, "From a Buffer idea") {
		t.Errorf("desc = %q", desc)
	}
	if name, _ := ideaToItem("  Title ", "body"); name != "Title" {
		t.Errorf("titled name = %q", name)
	}
	if name, _ := ideaToItem("", ""); name != "Buffer idea" {
		t.Errorf("empty name = %q", name)
	}
	if name, _ := ideaToItem(strings.Repeat("é", 300), ""); len([]rune(name)) != maxItemName {
		t.Errorf("long name has %d runes", len([]rune(name)))
	}
}

func TestHTMLToText(t *testing.T) {
	got := htmlToText(`<p>Hello <strong>there</strong></p><ul><li>one</li><li>two &amp; three</li></ul><p></p><p>end<br/>line</p>`)
	want := "Hello there\n\none\n\ntwo & three\n\nend\n\nline"
	if got != want {
		t.Errorf("got %q, want %q", got, want)
	}
}

func TestIdeaLinksPersistEncrypted(t *testing.T) {
	keyring.MockInit()
	vault.Reset()
	path := filepath.Join(t.TempDir(), "links.json")
	l := newIdeaLinks(path)
	if err := l.add(IdeaLink{IdeaID: "i1", ProjectID: "p1", ItemID: "it1", Key: "RELAY-9", At: time.Now()}); err != nil {
		t.Fatal(err)
	}
	again := newIdeaLinks(path)
	if link, ok := again.forIdea("i1"); !ok || link.Key != "RELAY-9" {
		t.Errorf("forIdea = %+v, %v", link, ok)
	}
	if link, ok := again.forItem("it1"); !ok || link.IdeaID != "i1" {
		t.Errorf("forItem = %+v, %v", link, ok)
	}
	if _, ok := again.forItem("other"); ok {
		t.Error("unrelated item linked")
	}
	if _, err := vault.ReadFile(path); err != nil {
		t.Errorf("not readable through the vault: %v", err)
	}
}

func TestIdeaLinksHidePrivate(t *testing.T) {
	keyring.MockInit()
	vault.Reset()
	host, _, _ := lockedHost(t)
	s := &BufferService{plane: host.plane, links: newIdeaLinks(filepath.Join(t.TempDir(), "links.json"))}
	saved := []IdeaLink{
		{IdeaID: "open", ProjectID: "p2", ItemID: "w1", Key: "WEB-1"},
		{IdeaID: "project", ProjectID: "p1", ItemID: "e1", Key: "ENG-1"},
		{IdeaID: "module", ProjectID: "p2", ItemID: "w2", Key: "WEB-2"},
		{IdeaID: "gone-project", ProjectID: "p9", ItemID: "x1", Key: "OLD-1"},
		{IdeaID: "gone-item", ProjectID: "p2", ItemID: "w9", Key: "WEB-9"},
	}
	for _, link := range saved {
		if err := s.links.add(link); err != nil {
			t.Fatal(err)
		}
	}
	check := func() {
		t.Helper()
		got := s.IdeaLinks()
		if len(got) != len(saved) || got["open"] != saved[0] {
			t.Fatalf("links = %+v", got)
		}
		for _, link := range saved[1:] {
			if got[link.IdeaID] != (IdeaLink{IdeaID: link.IdeaID}) {
				t.Errorf("%s not blanked: %+v", link.IdeaID, got[link.IdeaID])
			}
			_, err := s.IdeaToItem(t.Context(), IdeaToItemInput{IdeaID: link.IdeaID, ProjectID: "p2"})
			if err == nil || err.Error() != "this idea is already in Plane" {
				t.Errorf("%s: IdeaToItem error = %v", link.IdeaID, err)
			}
		}
	}
	check()
	// Unlocking shows the board, but private items still take no part.
	host.plane.locks.Unlock("project:ENG")
	host.plane.locks.Unlock("module:m-secret")
	check()
}
