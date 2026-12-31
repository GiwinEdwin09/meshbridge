import { useLayoutEffect, useRef } from "react";
import { formatTime, type LogLine } from "@meshbridge/shared";

/** Log lines, newest at the bottom. Follows new lines unless you've scrolled up to read. */
export function LogView({ lines, showSource = true }: { lines: LogLine[]; showSource?: boolean }) {
  const box = useRef<HTMLDivElement>(null);
  const follow = useRef(true);
  useLayoutEffect(() => {
    if (box.current && follow.current) box.current.scrollTop = box.current.scrollHeight;
  }, [lines]);
  return (
    <div
      className="log"
      ref={box}
      onScroll={(e) => {
        const el = e.currentTarget;
        follow.current = el.scrollHeight - el.scrollTop - el.clientHeight < 24;
      }}
    >
      {lines.length === 0 && <span className="faint">Nothing yet.</span>}
      {lines.map((l, i) => (
        <div key={i} className={l.level}>
          <span className="t">{formatTime(l.timestamp)}</span> {l.job_id ? <span className="t">[{l.job_id.slice(0, 8)}]</span> : null}{" "}
          {showSource && l.source !== "generator" ? <span className="t">{l.source}:</span> : null} {l.message}
        </div>
      ))}
    </div>
  );
}
