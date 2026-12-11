import { afterEach, describe, expect, it } from 'vitest';
import { cleanup, render, screen } from '@testing-library/react';
import * as Stub from './stub';

const lifecycle = { visible: true, active: false, reducedMotion: true } as const;
afterEach(cleanup);
describe('RF public optional display fallbacks', () => {
  it('keeps ordinary message bytes as escaped plain text', () => {
    const text = '  <img src=x>\r\n한글 e\u0301\t😀  ';
    const view = render(<Stub.LongMessageCollapse text={text} kind="text" lifecycle={lifecycle}/>);
    expect(view.container.textContent).toBe(text);
    expect(view.container.querySelector('img,details')).toBeNull();
  });
  it.each(['approval', 'error'] as const)('hides %s content handled by the app UI', kind => {
    const view = render(<Stub.LongMessageCollapse text="Dedicated app signal" kind={kind} lifecycle={lifecycle}/>);
    expect(view.container.textContent).toBe('');
    expect(view.container.childElementCount).toBe(0);
  });
  it('keeps the same composer DOM and raw text when lifecycle changes', () => {
    const text = '  합성 입력\r\n e\u0301\t😀  ';
    const content = <textarea aria-label="Draft" defaultValue={text}/>;
    const view = render(<Stub.PasteChip text={text} lifecycle={lifecycle}>{content}</Stub.PasteChip>);
    const input = screen.getByRole('textbox');
    view.rerender(<Stub.PasteChip text={text} lifecycle={{...lifecycle, visible:false}}>{content}</Stub.PasteChip>);
    expect(screen.getByRole('textbox')).toBe(input);
    expect(view.container.querySelectorAll('textarea')).toHaveLength(1);
  });
  it('hides optional displays without manufacturing provider data', () => {
    const view = render(<>
      <Stub.AgentHierarchy lifecycle={lifecycle}/>
      <Stub.SkeletonDataSet waitingForOutput={false} lifecycle={lifecycle}/>
      <Stub.LogTail viewer="terminal" lifecycle={lifecycle}/>
      <Stub.CompactionMarker lifecycle={lifecycle}/>
      <Stub.SessionStateBadge/>
    </>);
    expect(view.container.childElementCount).toBe(0);
    expect(Object.keys(Stub)).toHaveLength(7);
  });
});
