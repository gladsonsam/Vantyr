import { SegmentToggle } from "@/components/common/SegmentToggle";
import { Input } from "@vantyr/ui/components/input";
import { Label } from "@vantyr/ui/components/label";
import type { RouterLogin, RouterLoginMode } from "./routerLogin";

/** The sign-in choice and its fields, shared by connecting and changing the login. */
export function RouterLoginFields({
  id,
  login,
  onChange,
  onModeChange,
  disabled,
  replacing = false,
}: {
  id: string;
  login: RouterLogin;
  onChange: (login: RouterLogin) => void;
  /** Omit when the method can't be changed; the choice is then hidden. */
  onModeChange?: (mode: RouterLoginMode) => void;
  disabled: boolean;
  /** Fields hold new values, so browsers must not offer the saved ones. */
  replacing?: boolean;
}) {
  return (
    <>
      {onModeChange ? (
        <SegmentToggle
          label="Sign-in method"
          className="w-fit"
          value={login.mode}
          onChange={onModeChange}
          options={[
            { value: "session", label: "UniFi login", disabled },
            { value: "api_key", label: "API key", disabled },
          ]}
        />
      ) : null}
      {login.mode === "session" ? (
        <>
          <div className="space-y-2">
            <Label htmlFor={`${id}-username`}>Username</Label>
            <Input
              id={`${id}-username`}
              disabled={disabled}
              value={login.username}
              onChange={(event) => onChange({ ...login, username: event.target.value })}
              autoComplete="username"
              required
            />
          </div>
          <div className="space-y-2">
            <Label htmlFor={`${id}-password`}>Password</Label>
            <Input
              id={`${id}-password`}
              disabled={disabled}
              value={login.password}
              onChange={(event) => onChange({ ...login, password: event.target.value })}
              type="password"
              autoComplete={replacing ? "new-password" : "current-password"}
              required
            />
          </div>
        </>
      ) : (
        <div className="space-y-2">
          <Label htmlFor={`${id}-key`}>API key</Label>
          <Input
            id={`${id}-key`}
            disabled={disabled}
            value={login.key}
            onChange={(event) => onChange({ ...login, key: event.target.value })}
            type="password"
            autoComplete="off"
            required
          />
        </div>
      )}
    </>
  );
}
