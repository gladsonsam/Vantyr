/** A gesture can end before capture is acquired or released. Report that browser state. */
export function capturePointer(target: Element | null, pointerId: number): boolean {
  if (!target) return false;
  try {
    target.setPointerCapture(pointerId);
    return true;
  } catch {
    return false;
  }
}

export function releasePointer(target: Element | null, pointerId: number): boolean {
  if (!target) return false;
  try {
    if (target.hasPointerCapture(pointerId)) target.releasePointerCapture(pointerId);
    return true;
  } catch {
    return false;
  }
}
