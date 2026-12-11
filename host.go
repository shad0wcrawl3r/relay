package main

import "github.com/wailsapp/wails/v3/pkg/application"

// host is what services need from the app around them. Under Wails it's the
// Wails runtime; in relay-core (build tag core, the GPUI app's backend) the
// native UI provides these over its connection.
type host interface {
	// Emit sends an event to the UI.
	Emit(name string, data any)
	OpenURL(url string) error
	// OpenFileManager shows path in Finder or Explorer.
	OpenFileManager(path string) error
	// ChooseFile asks for one file or folder. Empty when cancelled.
	ChooseFile(opts FileChoice) (string, error)
}

// FileChoice describes a file dialog.
type FileChoice struct {
	Title string
	// Dirs asks for a folder instead of a file.
	Dirs bool
	Dir  string
	// FilterName and Pattern (e.g. "*.relaybackup") limit the files offered.
	FilterName, Pattern string
}

var appHost host = wailsHost{}

func emit(name string, data any) { appHost.Emit(name, data) }

type wailsHost struct{}

func (wailsHost) Emit(name string, data any) {
	if app := application.Get(); app != nil {
		app.Event.Emit(name, data)
	}
}

func (wailsHost) OpenURL(url string) error {
	return application.Get().Browser.OpenURL(url)
}

func (wailsHost) OpenFileManager(path string) error {
	return application.Get().Env.OpenFileManager(path, true)
}

func (wailsHost) ChooseFile(o FileChoice) (string, error) {
	d := application.Get().Dialog.OpenFile().SetTitle(o.Title)
	if o.Dirs {
		d = d.CanChooseDirectories(true).CanChooseFiles(false)
	} else {
		d = d.CanChooseFiles(true)
	}
	if o.Dir != "" {
		d = d.SetDirectory(o.Dir)
	}
	if o.Pattern != "" {
		d = d.AddFilter(o.FilterName, o.Pattern)
	}
	return d.PromptForSingleSelection()
}
