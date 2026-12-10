import { useEffect, useRef } from 'react';
import './tools.css';

export interface LinkConfirmProps {
  url: string;
  onOpen: () => void;
  onCopy: () => void;
  onCancel: () => void;
}

/** `url` in three parts — what comes before the host, the host, and the rest — for display. */
export function splitUrl(url: string): { before: string; host: string; after: string } {
  try {
    const parsed = new URL(url);
    if (parsed.host !== '') {
      const before = `${parsed.protocol}//`;
      const at = url.indexOf(parsed.host, before.length);
      if (at !== -1) return { before: url.slice(0, at), host: parsed.host, after: url.slice(at + parsed.host.length) };
    }
    // `mailto:` and the like: the address is the destination.
    return { before: parsed.protocol, host: url.slice(parsed.protocol.length), after: '' };
  } catch {
    return { before: '', host: url, after: '' };
  }
}

/**
 * The step between a click on a link in an answer and the browser opening it.
 *
 * A model writes its links, and an address can carry anything the model saw — a tracking number
 * from a clip, a line from a note — to the site it names, the moment it is opened. So the whole
 * address is shown, the host picked out, before anything leaves: Open, Copy or Cancel. Focus goes
 * to the dialog, not to Open, so the ↵ that follows a click cannot open it unread.
 */
export function LinkConfirm({ url, onOpen, onCopy, onCancel }: LinkConfirmProps) {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => ref.current?.focus(), []);
  const { before, host, after } = splitUrl(url);
  return (
    <div className="ask-overlay" role="dialog" aria-modal="true" aria-label="Open this link?">
      <div className="ask-overlay-panel ask-link-confirm" ref={ref} tabIndex={-1}>
        <div className="ask-link-title">Open this link?</div>
        <p className="ask-link-url">
          {before}
          <strong>{host}</strong>
          {after}
        </p>
        <p className="ask-tool-note">
          The model wrote this link. Everything in the address — including anything from your question, clips or
          notes — goes to <strong>{host}</strong> when it opens.
        </p>
        <div className="ask-tool-actions">
          <button type="button" className="ask-tool-allow" onClick={onOpen}>
            Open in browser
          </button>
          <button type="button" className="ask-tool-deny" onClick={onCopy}>
            Copy link
          </button>
          <button type="button" className="ask-tool-deny" onClick={onCancel}>
            Cancel
          </button>
        </div>
      </div>
    </div>
  );
}
