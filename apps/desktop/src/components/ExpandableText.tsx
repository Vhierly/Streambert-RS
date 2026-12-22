import { useEffect, useMemo, useState } from "react";
import { ChevronDown, ChevronUp } from "lucide-react";
import { splitReadableParagraphs } from "@/lib/textFormat";
import { cn } from "@/lib/utils";

type CollapsedLineCount = 2 | 3 | 4 | 5;

const LINE_CLAMP_CLASS: Record<CollapsedLineCount, string> = {
  2: "line-clamp-2",
  3: "line-clamp-3",
  4: "line-clamp-4",
  5: "line-clamp-5",
};

interface ExpandableTextProps {
  text: string | null | undefined;
  collapsedLines?: CollapsedLineCount;
  collapseThreshold?: number;
  expandLabel?: string;
  collapseLabel?: string;
  className?: string;
  textClassName?: string;
  resetKey?: string | number;
}

export function ExpandableText({
  text,
  collapsedLines = 4,
  collapseThreshold = 280,
  expandLabel = "Read more",
  collapseLabel = "Show less",
  className,
  textClassName,
  resetKey,
}: ExpandableTextProps) {
  const [expanded, setExpanded] = useState(false);

  useEffect(() => {
    setExpanded(false);
  }, [resetKey]);

  const paragraphs = useMemo(() => splitReadableParagraphs(text), [text]);

  if (paragraphs.length === 0) {
    return null;
  }

  const totalChars = paragraphs.reduce((acc, p) => acc + p.length, 0);
  const isExpandable =
    totalChars > collapseThreshold ||
    (paragraphs.length > 1 && totalChars > Math.round(collapseThreshold * 0.75));

  if (!isExpandable) {
    return (
      <div className={cn("space-y-3", className)}>
        {paragraphs.map((paragraph, idx) => (
          <p key={idx} className={textClassName}>
            {paragraph}
          </p>
        ))}
      </div>
    );
  }

  return (
    <div className={className}>
      {expanded ? (
        <div className="space-y-3">
          {paragraphs.map((paragraph, idx) => (
            <p key={idx} className={textClassName}>
              {paragraph}
            </p>
          ))}
        </div>
      ) : (
        <p className={cn(LINE_CLAMP_CLASS[collapsedLines], textClassName)}>
          {paragraphs.join(" ")}
        </p>
      )}

      <button
        type="button"
        aria-expanded={expanded}
        onClick={() => setExpanded((prev) => !prev)}
        className="mt-2 inline-flex items-center gap-1 rounded-[3px] text-[12.5px] font-medium text-brass transition-colors hover:text-brass-hover focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brass"
      >
        <span>{expanded ? collapseLabel : expandLabel}</span>
        {expanded ? (
          <ChevronUp size={14} aria-hidden="true" />
        ) : (
          <ChevronDown size={14} aria-hidden="true" />
        )}
      </button>
    </div>
  );
}
