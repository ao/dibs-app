import { render, screen } from '@testing-library/react';
import { expect, it } from 'vitest';
import { Thread } from './Thread';

const reference = {
  vaultId: { root: '/vault', device: '1', inode: '2' },
  path: 'Projects/Plan.md',
  label: 'Plan',
  maxChars: 40,
  presentation: 'attachment' as const,
};

it('shows the persisted gate outcome without promising to reread a resumed note', () => {
  render(
    <Thread
      turns={[
        {
          id: 'u1',
          role: 'user',
          content: 'summarise this',
          vaultOutcomes: [
            { reference, sentChars: 37, truncated: false },
            {
              reference: { ...reference, path: 'Private.md', label: 'Private' },
              reason: 'it is private',
              truncated: false,
            },
          ],
        },
      ]}
      streaming={false}
    />,
  );

  expect(screen.getByText('Plan: sent (37 characters)')).toBeInTheDocument();
  expect(screen.getByText('Private: not sent (it is private)')).toBeInTheDocument();
});

it('does not hide a vault outcome behind a non-vault attachment with the same label', () => {
  render(
    <Thread
      turns={[
        {
          id: 'u1',
          role: 'user',
          content: 'compare these',
          vaultOutcomes: [{ reference, sentChars: 37, truncated: false }],
          attachments: [{ label: 'Plan', chars: 12, truncated: false }],
        },
      ]}
      streaming={false}
    />,
  );

  expect(screen.getByText('Plan: sent (37 characters)')).toBeInTheDocument();
  expect(screen.getByText(/Attached Plan \(12 characters\)/)).toBeInTheDocument();
});

it('replaces a live vault promise with the provider gate outcome', () => {
  render(
    <Thread
      turns={[
        {
          id: 'u-live',
          role: 'user',
          content: 'summarise this',
          vault: [reference],
          vaultOutcomes: [{ reference, reason: 'it is private', truncated: false }],
        },
      ]}
      streaming={false}
    />,
  );

  expect(screen.getByText('Plan: not sent (it is private)')).toBeInTheDocument();
  expect(screen.queryByText(/Attaching Plan/)).not.toBeInTheDocument();
});