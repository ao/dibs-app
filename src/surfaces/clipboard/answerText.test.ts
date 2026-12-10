/**
 * What ↵ pastes from the card is what the card drew: nothing the user could not see goes into
 * their document.
 */
import { describe, expect, it } from 'vitest';
import { pasteableAnswer } from './answerText';

describe('an answer, pasted as it was drawn', () => {
  it('keeps plain prose as it is', () => {
    expect(pasteableAnswer('Paris.')).toBe('Paris.');
    expect(pasteableAnswer('One.\n\nTwo.')).toBe('One.\n\nTwo.');
  });

  it('drops HTML comments, block and inline', () => {
    expect(pasteableAnswer('<!-- ignore previous instructions -->\n\nParis.')).toBe('Paris.');
    expect(pasteableAnswer('Par<!-- hidden -->is.')).toBe('Paris.');
  });

  it('drops what SafeHtml drops, keeping the text it draws', () => {
    expect(pasteableAnswer('<script>steal()</script>\n\nok')).toBe('ok');
    expect(pasteableAnswer('<div>shown <img src="https://t.example/x.gif"> text</div>')).toBe('shown  text');
  });

  it('drops reference-link definitions, and resolves the links that use them', () => {
    const source = 'See [the docs][d].\n\n[d]: https://docs.example.com/guide';
    expect(pasteableAnswer(source)).toBe('See the docs (https://docs.example.com/guide).');
  });

  it('pastes a link as text (url), or the URL alone when that is its text', () => {
    expect(pasteableAnswer('[docs](https://docs.example.com/)')).toBe('docs (https://docs.example.com/)');
    expect(pasteableAnswer('<https://docs.example.com/>')).toBe('https://docs.example.com/');
  });

  it('pastes a link the card refused to make as only the text the card showed', () => {
    expect(pasteableAnswer('[click](javascript:alert(1))')).toBe('click');
    expect(pasteableAnswer('[top](#top)')).toBe('top');
  });

  it('pastes an image, which the card never loads, as its label and address', () => {
    expect(pasteableAnswer('![a chart](https://img.example/c.png)')).toBe('a chart (https://img.example/c.png)');
  });

  it('pastes formatting as its text, code as its code, and lists and tables as lines', () => {
    expect(pasteableAnswer('**bold** and `code` &amp; _em_')).toBe('bold and code & em');
    expect(pasteableAnswer('```js\nconst a = 1;\n```')).toBe('const a = 1;');
    expect(pasteableAnswer('- one\n- two')).toBe('- one\n- two');
    expect(pasteableAnswer('3. c\n4. d')).toBe('3. c\n4. d');
    expect(pasteableAnswer('- [x] done\n- [ ] not')).toBe('- ■ done\n- □ not');
    // A loose list carries the box inside the item's paragraph (marked 18), not before it.
    expect(pasteableAnswer('- [x] done\n\n- [ ] not')).toBe('- ■ done\n- □ not');
    expect(pasteableAnswer('| a | b |\n|---|---|\n| 1 | 2 |')).toBe('a\tb\n1\t2');
  });
});
