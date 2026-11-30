import type { ReactNode } from "react";
import { OptionCards } from "@/features/network/components/OptionCards";
import { Switch } from "@/components/common/SettingsSwitch";
import { type SafeSearchForm } from "./dnsSafeSearchForm";
import { ProviderLabel } from "./ProviderIcon";
import { SettingRow } from "./SettingRow";

const YOUTUBE_OPTIONS = [
  { value: "off", title: "Off", description: "YouTube works as normal." },
  { value: "moderate", title: "Moderate", description: "Hides most mature videos." },
  { value: "strict", title: "Strict", description: "Hides the most. The strictest setting." },
] as const;

/**
 * The three stateless provider controls shared by the global default and the per-device SafeSearch
 * editors. It renders no save state and reads no gateway values: the caller owns the draft and turns
 * it into the wire DTO on Save. Each editor passes its own explanation so the same switch does not
 * quietly change what the global default means for a device (or the other way round).
 */
export function SafeSearchProviderControls({
  form,
  locked,
  change,
  googleHelp,
  bingHelp,
  youtubeHelp,
}: {
  form: SafeSearchForm;
  locked: boolean;
  change: (patch: Partial<SafeSearchForm>) => void;
  googleHelp: ReactNode;
  bingHelp: ReactNode;
  youtubeHelp: ReactNode;
}) {
  return (
    <>
      <SettingRow label={<ProviderLabel provider="google" />} help={googleHelp}>
        <Switch
          aria-label="Google safe search"
          disabled={locked}
          checked={form.google}
          onCheckedChange={(google) => change({ google })}
        />
      </SettingRow>
      <SettingRow label={<ProviderLabel provider="bing" />} help={bingHelp}>
        <Switch
          aria-label="Bing safe search"
          disabled={locked}
          checked={form.bing}
          onCheckedChange={(bing) => change({ bing })}
        />
      </SettingRow>
      <div className="space-y-3 px-5 py-4">
        <div>
          <p className="text-sm font-medium">
            <ProviderLabel provider="youtube" label="YouTube Restricted Mode" />
          </p>
          <p className="text-[0.8125rem] text-muted-foreground">
            How much mature content YouTube hides. {youtubeHelp}
          </p>
        </div>
        <OptionCards
          label="YouTube Restricted Mode"
          value={form.youtube}
          disabled={locked}
          onChange={(youtube) => change({ youtube })}
          options={YOUTUBE_OPTIONS}
        />
      </div>
    </>
  );
}
