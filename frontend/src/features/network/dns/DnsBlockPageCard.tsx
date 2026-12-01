import { useMemo, useState } from "react";
import { PanelTop } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Textarea } from "@vantyr/ui/components/textarea";
import { BLOCK_PAGE_MAX_BYTES, validateBlockPageHtml } from "@/api/dnsManagementValidation";
import type { DnsDesiredView } from "@/api/types";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import type { DnsEditor } from "./dnsEditor";
import { ConfirmButton, SettingsActionBar } from "./SettingsActionBar";

/** Starting points. They are ordinary snippets: after saving, the server's own cleaned copy is shown. */
const PRESETS = [
  {
    name: "Simple",
    html: "<h1>This site is blocked</h1><p>This website isn’t available on this network.</p><p>If you think this is a mistake, ask a parent.</p>",
  },
  {
    name: "Homework time",
    html: "<h1>Not right now</h1><p>This site is paused so you can focus. Come back later.</p>",
  },
  {
    name: "Ask a parent",
    html: "<h1>Blocked</h1><p>A parent has blocked this site.</p><p>Ask them if you need it for something.</p>",
  },
] as const;

const utf8Len = (s: string) => new TextEncoder().encode(s).length;

/**
 * The preview is an isolated document: no scripts, no network, no access to this page. It is only an
 * approximation (the real page sits in a fixed shell that Vantyr controls), and it is never put into
 * this page's own DOM.
 */
function previewDocument(html: string) {
  return `<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'"><style>body{font:16px/1.5 system-ui,sans-serif;margin:24px;color:#e5e5e5;background:#161616}h1,h2,h3{margin:.2em 0}</style><body>${html}`;
}

/**
 * The text of the page shown when a blocked name is sent to a Vantyr page. Only plain structural text is
 * allowed: the server removes links, images, styles, forms and scripts and keeps its own cleaned copy.
 * This is an ordinary http page. It says nothing about https sites, which show a browser error.
 */
export function DnsBlockPageCard({
  desired,
  editor,
}: {
  desired: DnsDesiredView | null;
  editor: DnsEditor;
}) {
  const saved = desired?.config.runtime.block_page_html;
  const managed = saved !== undefined;
  const version = editor.expectedVersion;
  const [draft, setDraft] = useState<{ text: string; basis: number } | null>(null);
  const text = draft?.text ?? saved ?? "";
  const dirty = draft !== null && draft.text !== (saved ?? "");
  const moved = dirty && draft.basis !== version;
  const locked = editor.busy || editor.conflict;
  const problem = dirty ? validateBlockPageHtml(text) : null;
  const bytes = useMemo(() => utf8Len(text), [text]);
  const change = (next: string) => setDraft({ text: next, basis: draft?.basis ?? version });

  const save = async () => {
    const ok = await editor.run([{ op: "set_block_page_html", html: text }], version);
    if (ok) setDraft(null);
  };
  const reset = async () => {
    const ok = await editor.run([{ op: "reset_block_page_html" }], version);
    if (ok) setDraft(null);
  };

  return (
    <SettingsSection
      title="Block page"
      icon={<PanelTop />}
      help="The text shown when a blocked name is sent to a Vantyr page instead of failing. It only works for plain http sites: secure (https) sites show the browser's own error, and some browsers upgrade to https first. The page can't tell which site, device or person asked."
    >
      <div className="space-y-4 px-5 py-4">
        <div className="flex flex-wrap items-center gap-2">
          <span className="text-sm text-muted-foreground">Start from</span>
          {PRESETS.map((preset) => (
            <Button
              key={preset.name}
              type="button"
              variant="outline"
              size="sm"
              disabled={locked}
              onClick={() => change(preset.html)}
            >
              {preset.name}
            </Button>
          ))}
        </div>
        <BlockPageEditor
          text={text}
          locked={locked}
          problem={problem}
          change={change}
          bytes={bytes}
          managed={managed}
        />
      </div>
      <SettingsActionBar
        dirty={dirty}
        warning={
          moved
            ? `The saved settings changed to v${version} after you started editing (from v${draft.basis}). Your text is kept; saving replaces the saved page text.`
            : undefined
        }
        note={
          managed
            ? "Saved. Gateways show it only if their page listener is on; this does not prove it is live."
            : "Not set: gateways use Vantyr’s built-in page."
        }
        onDiscard={() => setDraft(null)}
        onSave={() => void save()}
        saveLabel={moved ? `Save over v${version}` : "Save"}
        saveDisabled={!dirty || problem !== null}
        busy={locked}
        secondary={
          managed ? (
            <ConfirmButton
              label="Use built-in page"
              title="Use the built-in block page?"
              confirmLabel="Use built-in"
              disabled={locked}
              body="Removes your page text only. Cache, blocked answers, SafeSearch, lists and services stay as they are."
              onConfirm={() => reset()}
            />
          ) : null
        }
      />
    </SettingsSection>
  );
}

function BlockPageEditor({
  text,
  locked,
  problem,
  change,
  bytes,
  managed,
}: {
  text: string;
  locked: boolean;
  problem: string | null;
  change: (next: string) => void;
  bytes: number;
  managed: boolean;
}) {
  return (
    <div className="grid gap-4 lg:grid-cols-2">
      <div className="space-y-1.5">
        <label htmlFor="block-page-text" className="text-sm font-medium">
          Page text
        </label>
        <Textarea
          id="block-page-text"
          value={text}
          disabled={locked}
          rows={10}
          spellCheck={false}
          aria-invalid={problem ? true : undefined}
          placeholder="<h1>This site is blocked</h1>"
          className="min-h-56 font-mono text-[0.8125rem]"
          onChange={(e) => change(e.target.value)}
        />
        <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
          <span>
            Headings, paragraphs, lists, bold, italic, code and quotes. Links, images, styles, forms
            and scripts are removed.
          </span>
          <span className={bytes > BLOCK_PAGE_MAX_BYTES ? "text-destructive" : undefined}>
            {bytes.toLocaleString("en")} / {BLOCK_PAGE_MAX_BYTES.toLocaleString("en")} bytes
          </span>
        </div>
        {problem ? (
          <p role="alert" className="text-xs text-destructive">
            {problem}
          </p>
        ) : null}
      </div>
      <div className="space-y-1.5">
        <p className="text-sm font-medium">Preview</p>
        {text.trim() === "" ? (
          <div className="flex h-[17rem] items-center justify-center rounded-lg border border-dashed border-border/70 px-4 text-center text-sm text-muted-foreground">
            {managed
              ? "Write some text to preview it."
              : "Vantyr’s built-in page is used until you save your own text."}
          </div>
        ) : (
          <iframe
            title="Block page preview"
            sandbox=""
            srcDoc={previewDocument(text)}
            className="h-[17rem] w-full rounded-lg border border-border/70 bg-[#161616]"
          />
        )}
        <p className="text-xs text-muted-foreground">
          Approximate. The real page uses a fixed Vantyr layout, and saving shows the cleaned text
          the server kept.
        </p>
      </div>
    </div>
  );
}
