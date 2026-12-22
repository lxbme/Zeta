import { useLayoutEffect, useRef, type SyntheticEvent } from "react";

export function useSettingsDialog(onClose: () => void, pending: boolean) {
  const ref = useRef<HTMLDialogElement>(null);

  useLayoutEffect(() => {
    const dialog = ref.current!;
    dialog.showModal();
    // Focus the surface so opening the dialog doesn't highlight its first control.
    dialog.focus({ preventScroll: true });
    return () => dialog.close();
  }, []);

  async function close() {
    const dialog = ref.current;
    if (!dialog?.open || dialog.inert) return;
    // Keep the modal in the top layer until the exit transition finishes.
    // Reduced motion has no animations to wait for.
    dialog.inert = true;
    await Promise.allSettled(dialog.getAnimations().map(animation => animation.finished));
    if (dialog.open) onClose();
  }

  function onCancel(event: SyntheticEvent<HTMLDialogElement>) {
    event.preventDefault();
    if (!pending) void close();
  }

  return { ref, onCancel, close };
}
