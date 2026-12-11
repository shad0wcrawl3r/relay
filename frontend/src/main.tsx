import React, { lazy, Suspense } from "react";
import ReactDOM from "react-dom/client";
import { ToastProvider } from "@/components/Toaster";
import { PlaneProvider } from "@/lib/store";
import { IntegrationsProvider } from "@/lib/integrations";
import { TerminalProvider } from "@/lib/terminal";
import { TooltipProvider } from "@/components/ui/tooltip";
import { DevMarker } from "@/components/DevMarker";
import { ZoomKeys } from "@/lib/zoom";
import "./index.css";

// The setup guide is a second window on the same bundle (guide.go). Each
// window loads only its own code.
const isGuide = new URLSearchParams(window.location.search).get("window") === "guide";
const App = lazy(() => import("./App"));
const Guide = lazy(() => import("@/views/guide/Guide").then((m) => ({ default: m.Guide })));

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <ToastProvider>
      <ZoomKeys />
      <DevMarker />
      <TooltipProvider>
        <PlaneProvider>
          <IntegrationsProvider>
            <Suspense fallback={null}>
              {isGuide ? (
                <Guide />
              ) : (
                <TerminalProvider>
                  <App />
                </TerminalProvider>
              )}
            </Suspense>
          </IntegrationsProvider>
        </PlaneProvider>
      </TooltipProvider>
    </ToastProvider>
  </React.StrictMode>,
);
