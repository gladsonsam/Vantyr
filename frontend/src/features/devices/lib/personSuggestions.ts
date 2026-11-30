/** Name hints only. Never an identity claim or an automatic assignment. */
export function suggestsPerson(deviceName: string, personName: string): boolean {
  const words = (value: string) =>
    value
      .normalize("NFKD")
      .replace(/[\u0300-\u036f]/g, "")
      .toLocaleLowerCase()
      .split(/[^\p{L}\p{N}]+/u)
      .filter(Boolean);
  const device = new Set(words(deviceName));
  const name = words(personName);
  return !!name[0] && name[0].length >= 3 && device.has(name[0]);
}
