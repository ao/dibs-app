/**
 * Where a clip came from on the web, on its row and in its preview — "Take me back"'s visible
 * half (`src-tauri/src/recall/`).
 *
 * Nothing at all for a clip with no page, and for a hidden one whatever its `meta` holds
 * (`recall.ts`'s `sourceUrl`). The host, not the address: the address can carry a path the user
 * would rather not have on screen, and the host is what they recognise.
 */
import type { Clip } from '@dibs/api';
import { imageText, sourceHost } from './recall';

/** The row's chip: `↩ example.com`, muted, after the text. */
export function SourceHost({ clip, openLabel }: { readonly clip: Clip; readonly openLabel?: string }) {
  const host = sourceHost(clip);
  if (host === null) return null;
  const hint = openLabel ? `Copied from ${host} — ${openLabel} opens it at the text` : `Copied from ${host}`;
  return (
    <span className="dibs-hub-source-host" title={hint} data-testid="source-host">
      ↩ {host}
    </span>
  );
}

/**
 * The preview pane's facts about where a clip came from: the page's host, and the text read in
 * an image. Rows for `ClipPreview`'s metadata list.
 */
export function recallFacts(clip: Clip): { label: string; value: string }[] {
  const rows: { label: string; value: string }[] = [];
  const host = sourceHost(clip);
  if (host !== null) rows.push({ label: 'Page', value: host });
  const text = imageText(clip);
  if (text !== null) rows.push({ label: 'Text in image', value: text.length > 280 ? `${text.slice(0, 280)}…` : text });
  return rows;
}
