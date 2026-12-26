import { readFileSync } from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";

const mainSource = readFileSync(path.join(__dirname, "main.ts"), "utf8");

describe("Desktop Shell Store loopback integration", () => {
  it("uses an explicit source-tree DEV-only auth relay and preserves the installed route", () => {
    expect(mainSource).toContain('process.defaultApp === true');
    expect(mainSource).toContain('process.env.OCP_MANAGED_DEV === "1" && process.env.OCP_DEV_CLOUD === "1"');
    expect(mainSource).toContain('const descriptor = devRequested ? undefined : process.env.OCP_STORE_BRIDGE_DESCRIPTOR');
    expect(mainSource).toContain('const DEV_AUTH_SCHEME = "ocp-dev-auth"');
    expect(mainSource).toContain('["--ocp-dev-browser-auth", String(bridge.port), process.execPath]');
    expect(mainSource).toContain('requireAuthPairing: devRequested');
    expect(mainSource).toContain('accountUrl.searchParams.set("desktop", "dev")');
    expect(mainSource).toContain('await shell.openExternal(pairedStoreUrl(accountUrl.toString(), devAuthPairingKey))');
    expect(mainSource).toContain('await shell.openExternal(pairedStoreUrl(accountUrl.toString()))');
    expect(mainSource).toContain('app.removeAsDefaultProtocolClient(DEV_AUTH_SCHEME');
    const openAccount = mainSource.slice(mainSource.indexOf('ipcMain.handle("ocp:open-account"'), mainSource.indexOf('ipcMain.handle("ocp:open-gemini-api-keys"'));
    expect(openAccount).not.toContain("openAnimationStudioWindow");
    expect(openAccount).not.toContain('setAsDefaultProtocolClient("ocp"');
    const nativeSource = readFileSync(path.join(__dirname, "../../../services/launcher/src/main.rs"), "utf8");
    expect(nativeSource).toContain('#[cfg(all(debug_assertions, feature = "dev-store-auth"))]');
    expect(nativeSource).toMatch(/relay_auth_handoff_at\(\s*"https:\/\/ocp-store-staging\.pages\.dev"/);
    expect(nativeSource).toContain('strip_prefix("ocp-dev-auth://auth/?grant=")');
    expect(nativeSource).toContain('Some(pairing)');
    expect(nativeSource).toContain('io::stdin().take(257).read_to_end');
  });

  it("binds the narrow loopback handoff receiver and routes only through Electron main", () => {
    expect(mainSource).toContain("startStoreLoopbackHandoffServer");
    expect(mainSource).toContain("port: sessionScoped ? 0 : STORE_LOOPBACK_PORT");
    expect(mainSource).toContain("OCP_STORE_BRIDGE_DESCRIPTOR");
    expect(mainSource).toContain("--ocp-verify-store-peer");
    expect(mainSource).toContain("pairedStoreUrl");
    expect(mainSource).toContain("onHandoff: routeInstallHandoff");
    expect(mainSource).toContain("http://127.0.0.1:5173");
    expect(mainSource).toContain("http://localhost:5173");
  });
});
