// The generated bindings import "@wailsio/runtime"; vite.config.ts points
// them here instead, so every call goes through Core.Call with this window's
// token (coreservice.go, design/plugins.md §4). Everything else is the real
// runtime.
//
// The token is kept in this module only: never in the DOM, storage or URLs.
import * as Runtime from "@wailsio/runtime";
import { CancellablePromise } from "@wailsio/runtime";
import * as Core from "../../bindings/github.com/shad0wcrawl3r/relay/coreservice";

export * from "@wailsio/runtime";

/** Must match ErrCoreToken in coreservice.go. */
const refused = (err: unknown) => err instanceof Error && err.message.includes("core: token refused");

let token: string | null = null;
let renewing: Promise<void> | null = null;

/** Gets this window's token. Go gives it once per page load; after a reload
 *  the old page's may still be out until Go sees the new page, so retry. */
function renew(): Promise<void> {
  renewing ??= (async () => {
    const deadline = Date.now() + 15_000;
    for (let wait = 50; ; wait = Math.min(wait * 2, 500)) {
      try {
        token = await Core.Token();
        return;
      } catch (err) {
        if (!refused(err) || Date.now() > deadline) throw err;
        await new Promise((r) => setTimeout(r, wait));
      }
    }
  })().finally(() => {
    renewing = null;
  });
  return renewing;
}

/** Call before the first binding call (main.tsx does, before rendering). */
export const connectCore = () => renew();

function byID(methodID: number, ...args: unknown[]): CancellablePromise<unknown> {
  let current: CancellablePromise<unknown> | null = null;
  const run = () => {
    if (token === null) throw new Error("core: not connected");
    current = Core.Call(token, methodID, args);
    return current;
  };
  // A refused token means the page was reloaded under us (Windows replaces
  // it once the load finishes): renew once and retry.
  const p = (async () => {
    try {
      return await run();
    } catch (err) {
      if (!refused(err)) throw err;
      await renew();
      return await run();
    }
  })();
  return new CancellablePromise<unknown>(
    (resolve, reject) => p.then(resolve, reject),
    (reason) => current?.cancel(reason),
  );
}

export const Call = {
  ...Runtime.Call,
  ByID: byID,
  ByName: (): never => {
    throw new Error("core: call bindings by ID");
  },
  Call: (): never => {
    throw new Error("core: call bindings by ID");
  },
};
