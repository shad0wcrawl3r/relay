import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { Guide } from "@/views/guide/Guide";
import { ToastProvider } from "@/components/Toaster";
import { PlaneProvider } from "@/lib/store";
import { IntegrationsProvider } from "@/lib/integrations";
import { TerminalProvider } from "@/lib/terminal";
import { TooltipProvider } from "@/components/ui/tooltip";
import { DevMarker } from "@/components/DevMarker";
import { ZoomKeys } from "@/lib/zoom";
import { connectCore } from "@/lib/core-runtime";
import "./index.css";

// The setup guide is a second window on the same bundle (guide.go).
const isGuide = new URLSearchParams(window.location.search).get("window") === "guide";

// Every Go call needs this window's Core token, and the page must hold it
// before it creates any iframe (design/plugins.md §4).
connectCore().then(() => ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <ToastProvider>
      <ZoomKeys />
      <DevMarker />
      <TooltipProvider>
        <PlaneProvider>
          <IntegrationsProvider>
            {isGuide ? (
              <Guide />
            ) : (
              <TerminalProvider>
                <App />
              </TerminalProvider>
            )}
          </IntegrationsProvider>
        </PlaneProvider>
      </TooltipProvider>
    </ToastProvider>
  </React.StrictMode>,
));
