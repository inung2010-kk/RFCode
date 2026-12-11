import * as React from "react";
import type { MotionProps } from "../lib/rf-contract";

/** Event-based gate. No polling, observer, timer or animation frame is created. */
export function useRendererActivity({
  active = false, visible = true, reducedMotion = false,
}: MotionProps = {}) {
  const [view, setView] = React.useState(() => ({
    visible: typeof document === "undefined" || document.visibilityState === "visible",
    focused: typeof document === "undefined" || document.hasFocus(),
    reduced: typeof window !== "undefined" &&
      Boolean(window.matchMedia?.("(prefers-reduced-motion: reduce)").matches),
  }));
  React.useEffect(() => {
    if (!active || !visible) return;
    const media = window.matchMedia?.("(prefers-reduced-motion: reduce)");
    const update = () => setView({
      visible: document.visibilityState === "visible",
      focused: document.hasFocus(),
      reduced: Boolean(media?.matches),
    });
    update();
    document.addEventListener("visibilitychange", update);
    window.addEventListener("blur", update);
    window.addEventListener("focus", update);
    media?.addEventListener("change", update);
    return () => {
      document.removeEventListener("visibilitychange", update);
      window.removeEventListener("blur", update);
      window.removeEventListener("focus", update);
      media?.removeEventListener("change", update);
    };
  }, [active, visible]);
  return active && visible && view.visible && view.focused &&
    !reducedMotion && !view.reduced;
}

