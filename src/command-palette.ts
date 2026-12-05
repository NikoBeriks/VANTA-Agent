import { byId, icon, make } from './dom';

type Command = { label: string; glyph: string; run: () => void };

export function initCommandPalette() {
  const dialog = byId<HTMLDialogElement>('command-palette');
  const query = byId<HTMLInputElement>('palette-query');
  const list = byId('palette-items');
  let commands: Command[] = [];
  let rows: HTMLButtonElement[] = [];
  let selected = -1;

  function highlight(index: number) {
    rows[selected]?.classList.remove('palette-selected');
    selected = index;
    rows[selected]?.classList.add('palette-selected');
    rows[selected]?.scrollIntoView({ block: 'nearest' });
  }

  function render() {
    const terms = query.value.toLocaleLowerCase('ru').trim().split(/\s+/);
    rows = commands.filter(({ label }) => terms.every((term) => label.toLocaleLowerCase('ru').includes(term))).map((command, index) => {
      const row = make('button', 'palette-item spotlight', command.label);
      row.type = 'button';
      row.prepend(icon(command.glyph));
      row.addEventListener('pointerenter', () => highlight(index));
      row.addEventListener('click', () => { dialog.close(); command.run(); });
      return row;
    });
    list.replaceChildren(...(rows.length ? rows : [make('p', 'palette-empty', 'Команды не найдены')]));
    selected = -1;
    if (rows.length) highlight(0);
  }

  query.addEventListener('input', render);
  dialog.addEventListener('keydown', (event) => {
    if (!rows.length) return;
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      const current = rows.indexOf(document.activeElement as HTMLButtonElement);
      const from = current >= 0 ? current : selected;
      highlight((from + (event.key === 'ArrowDown' ? 1 : rows.length - 1)) % rows.length);
      rows[selected].focus({ preventScroll: true });
    } else if (event.key === 'Enter' && document.activeElement === query) {
      event.preventDefault();
      rows[selected]?.click();
    }
  });
  dialog.addEventListener('click', (event) => {
    if (event.target === dialog) dialog.close();
  });

  return (entries: Command[]) => {
    commands = entries;
    query.value = '';
    if (!dialog.open) dialog.showModal();
    render();
    query.focus();
  };
}
