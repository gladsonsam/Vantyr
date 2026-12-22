import type { ReactNode } from "react";
import { HelpTip } from "@/components/common/HelpTip";

/** One titled part of the policy form. The card rules them off, so they need no box of their own. */
export function ComposerSection({
  title,
  help,
  children,
}: {
  title: string;
  help?: ReactNode;
  children: ReactNode;
}) {
  return (
    <div className="space-y-3 px-5 py-5">
      <h4 className="flex items-center gap-2 text-sm font-medium">
        {title}
        {help ? <HelpTip>{help}</HelpTip> : null}
      </h4>
      {children}
    </div>
  );
}
