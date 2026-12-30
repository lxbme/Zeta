import { getSvgPath } from "figma-squircle";
import type { ReactNode } from "react";

// WebKitGTK lacks CSS corner-shape. Use the control's CSS radius and actual
// size to clip its paint layer without clipping focus rings or hit targets.
const observer = new ResizeObserver(entries => {
  const surfaces = entries.map(({ target, contentRect }) => ({
    target,
    size: contentRect,
    radius: parseFloat(getComputedStyle(target).borderTopLeftRadius),
  }));
  for (const { target, size, radius } of surfaces) {
    if (!(target instanceof HTMLSpanElement) || !size.width || !size.height) continue;
    const curve = (inset: number) => getSvgPath({
      width: size.width - inset * 2,
      height: size.height - inset * 2,
      cornerRadius: radius - inset,
      cornerSmoothing: 0.6,
      preserveSmoothing: true,
    });
    target.style.clipPath = `path("${curve(0)}")`;
    if (target.firstElementChild instanceof HTMLSpanElement) {
      target.firstElementChild.style.clipPath = `path("${curve(1)}")`;
    }
  }
});

function observe(node: HTMLSpanElement | null) {
  if (!node) return;
  observer.observe(node);
  return () => observer.unobserve(node);
}

export function PanelSurface({ outlined, children }: { outlined?: boolean; children?: ReactNode }) {
  return (
    <span className="panel-surface" aria-hidden="true" ref={observe}>
      {(outlined || children) && <span>{children}</span>}
    </span>
  );
}
