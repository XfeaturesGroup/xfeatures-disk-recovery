/** Bytes the way hex viewers show them: address, numbers, letters. */
export function dump(hex: string, at: number, width: number): string {
  const lines: string[] = [];
  for (let i = 0; i < hex.length; i += width * 2) {
    const bytes = hex.slice(i, i + width * 2).match(/../g)!;
    const text = bytes.map((b) => {
      const c = parseInt(b, 16);
      return c > 31 && c < 127 ? String.fromCharCode(c) : '.';
    });
    lines.push(`${(at + i / 2).toString(16).padStart(10, '0')}  ${bytes.join(' ').padEnd(width * 3 - 1)}  ${text.join('')}`);
  }
  return lines.join('\n');
}
