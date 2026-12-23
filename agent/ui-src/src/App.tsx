import { useCallback, useEffect, useState } from "react";
import { PasswordGate } from "./components/PasswordGate";
import { SettingsPanel } from "./components/SettingsPanel";
import { useNativeChromeTheme } from "./hooks/useNativeChromeTheme";
import { invoke, listen } from "./lib/tauri";
import type { AgentConfig, AppScreen, InitialSettings, StatusResponse } from "./types";

const EMPTY_CONFIG: AgentConfig = {
  server_url: "",
  agent_name: "",
  agent_token: "",
  install_id: "",
  ui_password_hash: "",
  auto_update_enabled: false,
  tray_icon_enabled: true,
};

async function loadSettings(): Promise<InitialSettings> {
  const [config, status, appVersion] = await Promise.all([
    invoke<AgentConfig>("get_config").catch(() => EMPTY_CONFIG),
    invoke<StatusResponse>("get_status").catch((): StatusResponse => ({
      status: "Error",
      message: "IPC unavailable",
    })),
    invoke<string>("get_app_version").catch(() => ""),
  ]);
  return { config, status, appVersion };
}

export default function App() {
  useNativeChromeTheme();

  const [screen, setScreen] = useState<AppScreen>("loading");

  const openSettings = useCallback(() => loadSettings().then(setScreen), []);

  const checkLock = useCallback(() => {
    invoke<boolean>("has_ui_password")
      .catch(() => false)
      .then((has) => (has ? setScreen("password") : openSettings()));
  }, [openSettings]);

  const forceRelock = useCallback(() => {
    setScreen("password");
    checkLock();
  }, [checkLock]);

  useEffect(() => {
    checkLock();

    const unlistenLock = listen("lock_ui", () => {
      forceRelock();
    });

    return () => {
      unlistenLock.then((unlisten: () => void) => unlisten());
    };
  }, [checkLock, forceRelock]);

  // Over before a spinner could be more than a flicker.
  if (screen === "loading") return null;

  if (screen === "password") {
    return <PasswordGate onUnlock={openSettings} />;
  }

  return <SettingsPanel initial={screen} />;
}
