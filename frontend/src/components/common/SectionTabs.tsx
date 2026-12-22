import { useEffect, useRef } from "react";
import { TabsList, TabsTrigger } from "@vantyr/ui/components/tabs";
import { scrollSelectedIntoView } from "@/lib/scrollSelectedIntoView";

/** The underlined tab row for the sections of a page; put it inside `Tabs`. Scrolls when narrow. */
export function SectionTabs({
  label,
  items,
  active,
}: {
  label: string;
  items: readonly { id: string; label: string }[];
  active?: string;
}) {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => scrollSelectedIntoView(ref.current), [active]);
  return (
    <div className="min-w-0 border-b">
      <div ref={ref} className="overflow-x-auto [scrollbar-width:none]">
        <TabsList variant="line" aria-label={label} className="h-10">
          {items.map((item) => (
            <TabsTrigger
              key={item.id}
              value={item.id}
              className="flex-none px-3.5 group-data-horizontal/tabs:after:bottom-0"
            >
              {item.label}
            </TabsTrigger>
          ))}
        </TabsList>
      </div>
    </div>
  );
}
