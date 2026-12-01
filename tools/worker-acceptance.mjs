import { spawn, execFile } from 'node:child_process';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { resolve, join } from 'node:path';
import { createInterface } from 'node:readline';
import { promisify } from 'node:util';
import assert from 'node:assert/strict';

const exe = resolve(process.argv[2] ?? 'src-tauri/target/release/giga-worker.exe');
const run = promisify(execFile);
const temp = await mkdtemp(join(tmpdir(), 'giga-worker-'));
const workspace = join(temp, 'workspace');
const env = { ...process.env, GIGA_HARNESS_PROFILE: join(temp, 'profile') };
const options = { env, windowsHide:true, timeout:30_000, maxBuffer:2_000_000 };
const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const setup = ['--workspace',workspace,'--mock'];
let server;
try {
  await mkdir(workspace);
  await writeFile(join(workspace,'answer.txt'),'bad\n');
  await writeFile(join(workspace,'test_answer.py'),"import unittest\nfrom pathlib import Path\nclass Fixture(unittest.TestCase):\n def test_answer(self): self.assertEqual(Path('answer.txt').read_text().strip(), 'good')\n");
  const assignment = join(temp,'task.json');
  await writeFile(assignment, JSON.stringify({task:'GIGA_RETRY_FIXTURE',allow_checks:true}));
  const output = JSON.parse((await run(exe,['run',assignment,...setup,'--allow-checks'],options)).stdout);
  assert.equal(output.status,'done');
  assert.deepEqual(output.changed_files,['answer.txt']);
  assert(output.check_output.some((line) => /FAILED/.test(line)));
  assert(output.check_output.some((line) => /\bOK\b/.test(line)));
  assert.equal(await readFile(join(workspace,'answer.txt'),'utf8'),'good\n');
  assert.equal(JSON.parse((await run(exe,['status',output.id],options)).stdout).status,'done');

  await writeFile(join(workspace,'answer.txt'),'bad\n');
  await writeFile(assignment, JSON.stringify({task:'GIGA_FIXTURE_TEST',allow_checks:true,max_steps:2}));
  const stopped = await run(exe,['run',assignment,...setup,'--allow-checks'],options).then(
    () => assert.fail('Worker should report a paused task with exit code 1'),
    (error) => {
      assert.equal(error.code, 1);
      return JSON.parse(error.stdout);
    },
  );
  assert.equal(stopped.status,'paused');
  assert.equal(stopped.stop_reason,'step_limit');
  assert.equal(stopped.steps_used,2);
  assert.deepEqual(stopped.changed_files,['answer.txt']);
  const continued = JSON.parse((await run(exe,[
    'resume',stopped.id,...setup,'--allow-checks','--extra-steps','2',
  ],options)).stdout);
  assert.equal(continued.id,stopped.id);
  assert.equal(continued.status,'done');
  assert.equal(continued.steps_used,4);
  assert(continued.check_output.some((line) => /\bOK\b/.test(line)));

  server = spawn(exe,['serve',...setup],{env,windowsHide:true,stdio:['pipe','pipe','inherit']});
  const replies = createInterface({input:server.stdout})[Symbol.asyncIterator]();
  let nextId = 0;
  async function send(method, params) {
    const id = ++nextId;
    server.stdin.write(JSON.stringify({id,method,params}) + '\n');
    const line = await replies.next();
    assert.equal(line.done,false);
    const reply = JSON.parse(line.value);
    assert.equal(reply.id,id);
    assert(!reply.error,reply.error);
    return reply.result;
  }
  async function wait(id, accept) {
    for (let attempt=0;attempt<80;attempt++) {
      const current = await send('status',{id});
      if (accept(current.status)) return current.status;
      await pause(100);
    }
    throw Error('Worker не сменил статус');
  }
  const first = await send('submit',{task:'GIGA_CANCEL_TEST'});
  await wait(first.id, (status) => status === 'running');
  const second = await send('submit',{task:'Проверь IPC'});
  assert(['queued','running'].includes((await send('status',{id:second.id})).status));
  assert.equal((await send('cancel',{id:first.id})).cancellation_requested,true);
  assert.equal(await wait(first.id,(status)=>status==='cancelled'),'cancelled');
  await wait(second.id,(status)=>status==='done');
  assert.equal((await send('result',{id:second.id})).status,'done');
  await writeFile(join(workspace,'answer.txt'),'bad\n');
  const third = await send('submit',{task:'GIGA_FIXTURE_TEST',max_steps:1});
  await wait(third.id,(status)=>status==='paused');
  const progress = await send('status',{id:third.id});
  assert.equal(progress.steps_used,1);
  assert.equal(progress.steps_remaining,0);
  assert.equal((await send('resume',{id:third.id,extra_steps:3})).id,third.id);
  await wait(third.id,(status)=>status==='done');
  assert.equal((await send('result',{id:third.id})).steps_used,4);
  const exited = once(server,'exit');
  server.stdin.end();
  assert.equal((await exited)[0],0);
  console.log(JSON.stringify({status:'passed', cli:'bad -> failed test -> good -> passed test, pause and resume', ipc:'submit, queue, status, cancel, resume, result, EOF'}));
} finally {
  if (server && server.exitCode === null) server.kill();
  await rm(temp,{recursive:true,force:true,maxRetries:5,retryDelay:200});
}
