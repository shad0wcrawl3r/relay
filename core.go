//go:build core

// relay-core: the GPUI app's backend. Build with `go build -tags core`.
// The native UI starts it with one end of a socketpair as fd 3 and talks
// internal/rpc over it; when the UI goes away, the core shuts down.

package main

import (
	"context"
	"errors"
	"net"
	"os"
	"os/exec"
	"os/signal"
	"runtime"
	"syscall"

	"github.com/shad0wcrawl3r/relay/internal/logs"
	"github.com/shad0wcrawl3r/relay/internal/rpc"
	"github.com/wailsapp/wails/v3/pkg/application"
)

var coreLog = logs.For("core")

// errInUI: file dialogs belong to the native UI, which passes the path.
var errInUI = errors.New("choose the file in the app")

type coreHost struct{ srv *rpc.Server }

func (h coreHost) Emit(name string, data any) { h.srv.Emit(name, data) }

func (coreHost) OpenURL(url string) error { return openWith(url) }

func (coreHost) OpenFileManager(path string) error {
	if runtime.GOOS == "darwin" {
		return exec.Command("open", "-R", path).Run()
	}
	return openWith(path)
}

func (coreHost) ChooseFile(FileChoice) (string, error) { return "", errInUI }

func openWith(target string) error {
	cmd := "xdg-open"
	if runtime.GOOS == "darwin" {
		cmd = "open"
	}
	return exec.Command(cmd, target).Start()
}

// coreStop ends the core; quit (Settings → clear data, updates) uses it.
var coreStop context.CancelFunc

// quit tells the UI to quit, then shuts the core down.
func quit() {
	emit("app:quit", nil)
	if coreStop != nil {
		coreStop()
	}
}

// CoreService answers the UI's handshake.
type CoreService struct{ srv *rpc.Server }

// Methods lists every method the UI can call.
func (c *CoreService) Methods() []string { return c.srv.Methods() }

type starter interface {
	ServiceStartup(context.Context, application.ServiceOptions) error
}

type stopper interface{ ServiceShutdown() error }

func main() {
	// Clear all data runs the core again this way once it has exited.
	if clearDataCommand(os.Args[1:]) {
		return
	}
	f := os.NewFile(3, "ui")
	conn, err := net.FileConn(f)
	f.Close()
	if err != nil {
		os.Stderr.WriteString("relay-core is started by the Relay app (no UI connection on fd 3)\n")
		os.Exit(2)
	}

	// The app says so when its Plane plugin serves PlaneService.
	planeByPlugin.Store(os.Getenv("RELAY_PLANE_BY_PLUGIN") == "1")

	srv := rpc.NewServer()
	appHost = coreHost{srv}
	svc := newServices()
	for name, s := range svc.named() {
		srv.Register(name, s)
	}
	srv.Register("Core", &CoreService{srv})
	// Only the native app has plugins, so the Wails app doesn't serve this.
	host := newPluginHostService(svc.ai, svc.posts, svc.plane)
	srv.Register("PluginHostService", host)
	if planeByPlugin.Load() {
		svc.prefs.projects = pluginProjects(host.call)
	}

	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()
	coreStop = stop
	for name, s := range svc.named() {
		if st, ok := s.(starter); ok {
			if err := st.ServiceStartup(ctx, application.ServiceOptions{}); err != nil {
				coreLog.Error("service failed to start", "service", name, "error", err)
			}
		}
	}
	coreLog.Notice("serving", "methods", len(srv.Methods()))
	// Quit or a signal: closing the connection ends Serve.
	go func() {
		<-ctx.Done()
		conn.Close()
	}()
	if err := srv.Serve(ctx, conn); err != nil {
		coreLog.Warn("connection ended", "error", err)
	}
	for _, s := range svc.named() {
		if st, ok := s.(stopper); ok {
			_ = st.ServiceShutdown()
		}
	}
}
