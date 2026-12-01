import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { realpathSync, statSync } from 'node:fs';
import { dirname, isAbsolute, resolve } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const latestHandshake = '2025-11-25';
const handshakeVersions = new Set([latestHandshake, '2025-06-18', '2025-03-26', '2024-11-05']);
const requestLimit = 131_072;
const resultLimit = 2 * 1024 * 1024;
const taskLimit = 32_000;
const uuid = /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/i;

const jobSchema = {
  type: 'object',
  properties: { id: { type: 'string', pattern: uuid.source, description: 'UUID, возвращённый worker_submit' } },
  required: ['id'],
  additionalProperties: false,
};

const tools = [
  {
    name: 'worker_submit',
    description: 'Поставить задачу разработки в очередь выбранной оператором рабочей папки. Проверки требуют allow_checks и разрешения при запуске сервера.',
    inputSchema: {
      type: 'object',
      properties: {
        task: { type: 'string', minLength: 1, maxLength: taskLimit },
        allow_checks: { type: 'boolean', default: false },
      },
      required: ['task'],
      additionalProperties: false,
    },
  },
  {
    name: 'worker_status',
    description: 'Получить статус задания этой MCP-сессии.',
    inputSchema: jobSchema,
    annotations: { readOnlyHint: true },
  },
  {
    name: 'worker_result',
    description: 'Получить структурированный итог задания этой MCP-сессии, отчёт, изменения и журнал.',
    inputSchema: jobSchema,
    annotations: { readOnlyHint: true },
  },
  {
    name: 'worker_cancel',
    description: 'Запросить остановку ещё активного задания этой MCP-сессии.',
    inputSchema: jobSchema,
  },
];

const methods = new Map([
  ['worker_submit', 'submit'],
  ['worker_status', 'status'],
  ['worker_result', 'result'],
  ['worker_cancel', 'cancel'],
]);

function isObject(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

async function* lines(readable, limit) {
  const decoder = new TextDecoder('utf-8', { fatal: true });
  let fragments = [];
  let size = 0;
  for await (const source of readable) {
    const bytes = Buffer.isBuffer(source) ? source : Buffer.from(source);
    for (let offset = 0; offset < bytes.length;) {
      const newline = bytes.indexOf(10, offset);
      const end = newline < 0 ? bytes.length : newline;
      const fragment = bytes.subarray(offset, end);
      size += fragment.length;
      if (size >= limit) throw new Error('Сообщение IPC превышает допустимый размер');
      if (fragment.length) fragments.push(fragment);
      if (newline < 0) break;
      yield decoder.decode(Buffer.concat(fragments, size));
      fragments = [];
      size = 0;
      offset = newline + 1;
    }
  }
  if (size) yield decoder.decode(Buffer.concat(fragments, size));
}

function write(stream, value) {
  const wire = JSON.stringify(value) + '\n';
  return new Promise((done, fail) => {
    stream.write(wire, error => error ? fail(error) : done());
  });
}

export class WorkerLink {
  #launch;
  #child;
  #closing;
  #exited;
  #nextId = 0;
  #pending;
  #failure;

  constructor(launch) {
    this.#launch = launch;
  }

  #fail(error) {
    this.#failure ??= error;
    this.#pending?.reject(this.#failure);
  }

  #start() {
    this.#child = this.#launch();
    this.#child.on('error', () => this.#fail(new Error('Не удалось запустить Giga Worker')));
    this.#child.stdin.on('error', () => this.#fail(new Error('Канал записи Giga Worker закрыт')));
    this.#exited = once(this.#child, 'close').catch(() => undefined);
    this.#exited.then(() => this.#fail(new Error('Giga Worker завершил работу')));
    void this.#listen();
  }

  async #listen() {
    try {
      for await (const line of lines(this.#child.stdout, resultLimit)) {
        const response = JSON.parse(line);
        if (!isObject(response)) throw new Error('Некорректный ответ Giga Worker');
        if (response.status === 'error' && !Object.hasOwn(response, 'id')) {
          throw new Error(workerError(response.error));
        }
        if (!this.#pending || response.id !== this.#pending.id) {
          throw new Error('Giga Worker вернул неожиданный идентификатор запроса');
        }
        if (Object.hasOwn(response, 'error')) {
          this.#pending.reject(new Error(workerError(response.error)));
        } else if (isObject(response.result)) {
          this.#pending.resolve(response.result);
        } else {
          throw new Error('Giga Worker вернул неизвестный формат результата');
        }
      }
      this.#fail(new Error('Канал чтения Giga Worker закрыт'));
    } catch (error) {
      this.#fail(error instanceof SyntaxError ? new Error('Giga Worker вернул некорректный JSON') : error);
    }
  }

  async request(method, params) {
    if (this.#failure) throw this.#failure;
    if (this.#closing) throw new Error('Канал Giga Worker закрыт');
    if (this.#pending) throw new Error('Giga Worker уже обрабатывает запрос IPC');
    if (!this.#child) this.#start();

    const id = ++this.#nextId;
    const message = { id, method, params };
    if (Buffer.byteLength(JSON.stringify(message)) + 1 > requestLimit) {
      throw new Error('Задание слишком велико для IPC Giga Worker');
    }
    let timer;
    try {
      return await new Promise((resolveReply, reject) => {
        this.#pending = { id, resolve: resolveReply, reject };
        timer = setTimeout(() => {
          this.#fail(new Error('Giga Worker не ответил вовремя. Результат запроса неизвестен'));
        }, 12_000);
        void write(this.#child.stdin, message).catch(() => {
          this.#fail(new Error('Не удалось передать запрос Giga Worker'));
        });
      });
    } finally {
      clearTimeout(timer);
      this.#pending = undefined;
    }
  }

  async close() {
    if (this.#closing) return;
    this.#closing = true;
    if (!this.#child) return;
    this.#child.stdin.end();
    const exited = await Promise.race([
      this.#exited.then(() => true),
      sleep(6_000, false, { ref: false }),
    ]);
    if (!exited) {
      this.#child.kill();
      await this.#exited;
    }
  }
}

function workerError(value) {
  if (typeof value !== 'string' || value.length === 0) {
    return 'Giga Worker сообщил об ошибке';
  }
  return value.slice(0, 800).replace(/[\r\n\x00-\x1f]/g, ' ');
}

function failure(id, code, message) {
  return { jsonrpc: '2.0', id, error: { code, message } };
}

function success(id, result) {
  return { jsonrpc: '2.0', id, result };
}

function toolError(message) {
  return { isError: true, content: [{ type: 'text', text: message }] };
}

function setupDispatcher(worker) {
  let protocol;
  let ready = false;
  const jobs = new Set();

  return async request => {
    if (!isObject(request) || request.jsonrpc !== '2.0' || typeof request.method !== 'string') {
      return failure(null, -32600, 'Invalid Request');
    }
    if (!Object.hasOwn(request, 'id')) {
      if (request.method === 'notifications/initialized' && protocol) ready = true;
      return undefined;
    }

    const { id, method, params } = request;
    if (!(typeof id === 'string' || Number.isSafeInteger(id))) {
      return failure(null, -32600, 'Invalid Request');
    }

    if (method === 'ping') return success(id, {});
    if (method === 'server/discover') return failure(id, -32601, 'Method not found');
    if (method === 'initialize') {
      if (protocol || !isObject(params) || typeof params.protocolVersion !== 'string'
        || !isObject(params.capabilities) || !isObject(params.clientInfo)
        || typeof params.clientInfo.name !== 'string' || typeof params.clientInfo.version !== 'string') {
        return failure(id, -32602, 'Invalid initialization parameters');
      }
      protocol = handshakeVersions.has(params.protocolVersion) ? params.protocolVersion : latestHandshake;
      return success(id, {
        protocolVersion: protocol,
        capabilities: { tools: { listChanged: false } },
        serverInfo: { name: 'giga-harness-worker', version: '0.1.0' },
      });
    }
    if (!ready) return failure(id, -32002, 'MCP initialization is incomplete');
    if (method === 'tools/list') {
      if (params !== undefined && (!isObject(params) || params.cursor !== undefined)) {
        return failure(id, -32602, 'Invalid tool cursor');
      }
      return success(id, { tools });
    }
    if (method !== 'tools/call') return failure(id, -32601, 'Method not found');
    if (!isObject(params) || !(typeof params.name === 'string' && methods.has(params.name))) {
      return failure(id, -32602, 'Unknown Worker tool');
    }

    try {
      const selected = methods.get(params.name);
      const input = callArguments(selected, params.arguments, jobs);
      const data = await worker.request(selected, input);
      if (selected === 'submit') {
        if (typeof data.id !== 'string' || !uuid.test(data.id)) throw new Error('Giga Worker не вернул UUID задания');
        jobs.add(data.id);
      }
      const result = {
        content: [{ type: 'text', text: JSON.stringify(data) }],
      };
      if (protocol >= '2025-06-18') result.structuredContent = data;
      return success(id, result);
    } catch (error) {
      return success(id, toolError(error instanceof Error ? error.message : 'Операция Giga Worker завершилась ошибкой'));
    }
  };
}

function callArguments(method, args, jobs) {
  if (!isObject(args)) throw new Error('Нужны параметры Worker');
  if (method === 'submit') {
    if (Object.keys(args).some(key => key !== 'task' && key !== 'allow_checks')
      || typeof args.task !== 'string' || !args.task.trim() || Buffer.byteLength(args.task) > taskLimit
      || (Object.hasOwn(args, 'allow_checks') && typeof args.allow_checks !== 'boolean')) {
      throw new Error('Укажите задание до 32 000 байт и необязательный флаг allow_checks');
    }
    return { task: args.task, allow_checks: args.allow_checks ?? false };
  }
  if (Object.keys(args).length !== 1 || typeof args.id !== 'string' || !jobs.has(args.id)) {
    throw new Error('Укажите UUID задания, полученный в этой MCP-сессии');
  }
  return { id: args.id };
}

export async function serve(input, output, worker) {
  const dispatch = setupDispatcher(worker);
  try {
    for await (const line of lines(input, requestLimit)) {
      let request;
      try {
        request = JSON.parse(line);
      } catch {
        await write(output, failure(null, -32700, 'Parse error'));
        continue;
      }
      const response = await dispatch(request);
      if (response) await write(output, response);
    }
  } finally {
    await worker.close();
  }
}

function preferences(args) {
  const configuration = { mock: false, checks: false };
  const seen = new Set();
  for (let index = 0; index < args.length; index += 1) {
    const flag = args[index];
    if (seen.has(flag)) throw new Error('Флаги запуска MCP указываются один раз');
    seen.add(flag);
    switch (flag) {
      case '--worker':
        configuration.worker = args[++index];
        break;
      case '--workspace':
        configuration.workspace = args[++index];
        break;
      case '--mock':
        configuration.mock = true;
        break;
      case '--allow-checks':
        configuration.checks = true;
        break;
      default:
        throw new Error('Неизвестный параметр запуска Giga Worker MCP');
    }
  }

  const { worker, workspace } = configuration;
  if (!worker || !workspace || !isAbsolute(worker) || !isAbsolute(workspace)) {
    throw new Error('Укажите абсолютные пути в --worker и --workspace');
  }
  const realWorker = realpathSync(worker);
  const realWorkspace = realpathSync(workspace);
  if (!statSync(realWorker).isFile() || !statSync(realWorkspace).isDirectory()
    || (process.platform === 'win32' && !realWorker.toLowerCase().endsWith('.exe'))) {
    throw new Error('Нужны исполняемый файл Giga Worker и рабочая папка');
  }
  return { ...configuration, worker: realWorker, workspace: realWorkspace };
}

async function run() {
  const settings = preferences(process.argv.slice(2));
  const args = ['serve', '--workspace', settings.workspace];
  if (settings.mock) args.push('--mock');
  if (settings.checks) args.push('--allow-checks');
  const worker = new WorkerLink(() => spawn(settings.worker, args, {
    cwd: dirname(settings.worker),
    stdio: ['pipe', 'pipe', 'ignore'],
    shell: false,
    windowsHide: true,
  }));
  process.stdout.on('error', () => process.stdin.destroy());
  process.once('SIGINT', () => process.stdin.destroy());
  process.once('SIGTERM', () => process.stdin.destroy());
  await serve(process.stdin, process.stdout, worker);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  run().catch(error => {
    process.stderr.write('Giga Worker MCP. ' + (error instanceof Error ? error.message : 'Ошибка IPC') + '\n');
    process.exitCode = 1;
  });
}
