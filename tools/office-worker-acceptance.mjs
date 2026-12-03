import { execFile } from 'node:child_process';
import { mkdir, mkdtemp, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import assert from 'node:assert/strict';
import { promisify } from 'node:util';

const worker = resolve(process.argv[2] ?? 'src-tauri/target/release/giga-worker.exe');
const results = resolve(process.argv[3] ?? 'release/office-worker');
const local = await mkdtemp(join(tmpdir(), 'giga-office-worker-'));
await mkdir(results, { recursive: true });

for (const format of ['docx', 'xlsx', 'pptx']) {
  const task = join(local, 'task.json');
  await writeFile(task, JSON.stringify({ task: 'GIGA_OFFICE_FIXTURE_' + format.toUpperCase() }));
  const { stdout } = await promisify(execFile)(worker, ['run', task, '--mock', '--workspace', results], {
    env: { ...process.env, GIGA_HARNESS_PROFILE: join(local, 'profile') },
    timeout: 240_000,
    windowsHide: true,
  });
  const reply = JSON.parse(stdout);
  assert.equal(reply.status, 'done');
  const responses = reply.events.filter((event) => event.kind === 'result').map((event) => event.text);
  assert.deepEqual(responses, [
    'Office сохранил ' + format + '.' + format,
    'Office сохранил ' + format + '.' + format,
    'Office сохранил ' + format + '.pdf',
  ]);
  for (const suffix of [format, 'pdf']) {
    assert((await stat(join(results, format + '.' + suffix))).size > 0);
  }
  console.log(JSON.stringify({ format, id: reply.id, profile: join(local, 'profile') }));
}
