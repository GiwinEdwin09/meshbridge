import { useEffect, useMemo, useRef } from "react";
import uPlot from "uplot";
import { cssVar, useDarkMode, type Stats } from "@meshbridge/shared";

export interface SeriesDef {
  label: string;
  /** CSS variable holding the colour, e.g. `--chart-1`. */
  color: string;
}

/**
 * A live line chart over time (uPlot). `data[0]` is unix seconds, then one array per series.
 * Rebuilt when the theme changes so the colours follow it.
 */
export function LineChart({
  data,
  series,
  unit,
  max,
  height = 150,
}: {
  data: uPlot.AlignedData;
  series: SeriesDef[];
  unit: string;
  max?: number;
  height?: number;
}) {
  const box = useRef<HTMLDivElement>(null);
  const plot = useRef<uPlot | null>(null);
  const dark = useDarkMode();
  const dataRef = useRef(data);
  dataRef.current = data;
  const key = series.map((s) => s.label + s.color).join("|");

  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const muted = cssVar("--fg-muted");
    const grid = cssVar("--chart-grid");
    const fmt = (v: number | null) => (v == null ? "–" : `${v >= 100 ? Math.round(v) : Number(v.toFixed(1))}${unit}`);
    const opts: uPlot.Options = {
      width: Math.max(200, el.clientWidth),
      height,
      cursor: { drag: { x: false, y: false } },
      scales: {
        x: { time: true },
        y: { range: (_u, _min, dataMax) => [0, max ?? Math.max(10, Math.ceil((dataMax ?? 0) * 1.15))] },
      },
      axes: [
        { stroke: muted, grid: { stroke: grid, width: 1 }, ticks: { stroke: grid, width: 1 }, font: "11px system-ui" },
        {
          stroke: muted,
          grid: { stroke: grid, width: 1 },
          ticks: { stroke: grid, width: 1 },
          size: 48,
          font: "11px system-ui",
          values: (_u, vals) => vals.map((v) => `${v}${unit}`),
        },
      ],
      series: [
        {},
        ...series.map((s) => {
          const c = cssVar(s.color);
          return { label: s.label, stroke: c, width: 1.5, fill: c.startsWith("#") && c.length === 7 ? `${c}1f` : undefined, value: (_u: uPlot, v: number | null) => fmt(v) };
        }),
      ],
    };
    plot.current = new uPlot(opts, dataRef.current, el);
    const ro = new ResizeObserver(() => {
      if (plot.current && el.clientWidth > 0) plot.current.setSize({ width: el.clientWidth, height });
    });
    ro.observe(el);
    return () => {
      ro.disconnect();
      plot.current?.destroy();
      plot.current = null;
    };
  }, [dark, key, unit, max, height]);

  useEffect(() => {
    plot.current?.setData(data);
  }, [data]);

  return <div className="chart" ref={box} />;
}

/** Columns for the charts, from the stats history (first GPU only). */
export function useStatsSeries(history: Stats[]) {
  return useMemo(() => {
    const xs = history.map((s) => s.timestamp / 1000);
    const gpu = history.map((s) => s.gpu[0] ?? null);
    return {
      hasGpu: gpu.some((g) => g != null),
      gpu: [xs, gpu.map((g) => g?.util_pct ?? null), gpu.map((g) => (g && g.vram_total > 0 ? (g.vram_used / g.vram_total) * 100 : null))] as uPlot.AlignedData,
      temp: [xs, gpu.map((g) => g?.temp_c ?? null)] as uPlot.AlignedData,
      system: [xs, history.map((s) => s.cpu.usage_pct), history.map((s) => (s.ram.total > 0 ? (s.ram.used / s.ram.total) * 100 : null))] as uPlot.AlignedData,
    };
  }, [history]);
}
