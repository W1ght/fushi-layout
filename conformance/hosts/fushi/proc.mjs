// Fushi 宿主对照 · 外部命令解析：一律先解析出绝对路径再执行，不把「按 PATH 找哪个可执行文件」
// 交给 spawn（避免当前目录或 PATH 前部的同名程序被意外执行）。

import { existsSync, statSync } from 'node:fs';
import { delimiter, isAbsolute, join } from 'node:path';

/**
 * 在 PATH 里找可执行文件，返回绝对路径；找不到抛错。Windows 上按 PATHEXT 补扩展名。
 * 已是绝对路径的直接校验存在性后返回。
 * @param {string} name 命令名（如 cargo、git、dart）或绝对路径
 * @param {NodeJS.ProcessEnv} [env]
 * @param {NodeJS.Platform} [platform]
 * @returns {string}
 */
export function resolveExecutable(name, env = process.env, platform = process.platform) {
  const isFile = (/** @type {string} */ p) => existsSync(p) && statSync(p).isFile();
  if (isAbsolute(name)) {
    if (isFile(name)) return name;
    throw new Error(`找不到可执行文件：${name}`);
  }
  const exts =
    platform === 'win32'
      ? ['', ...(env.PATHEXT ?? '.COM;.EXE;.BAT;.CMD').split(';').filter(Boolean).map((e) => e.toLowerCase())]
      : [''];
  const dirs = (env.PATH ?? env.Path ?? '').split(platform === 'win32' ? ';' : delimiter).filter((d) => isAbsolute(d));
  for (const dir of dirs) {
    for (const ext of exts) {
      // Windows 上无扩展名的同名文件（Git Bash 的 shell 脚本）不能直接 spawn，跳过。
      if (platform === 'win32' && ext === '') continue;
      const p = join(dir, name + ext);
      if (isFile(p)) return p;
    }
    if (platform !== 'win32' && isFile(join(dir, name))) return join(dir, name);
  }
  throw new Error(`在 PATH 里找不到 ${name}`);
}

/**
 * 生成可直接交给 spawn 的「绝对路径命令 + 参数 + 选项」。Windows 上的 .bat / .cmd 只能经 cmd.exe 起，
 * 这时命令是 %ComSpec% 的绝对路径，批处理本身也以绝对路径出现在命令行里（原样传给 cmd，不经 Node 转义）。
 * @param {string} name
 * @param {string[]} args
 * @returns {{ cmd: string, args: string[], options: { windowsVerbatimArguments?: boolean } }}
 */
export function commandLine(name, args) {
  const exe = resolveExecutable(name);
  if (process.platform === 'win32' && /\.(bat|cmd)$/i.test(exe)) {
    const comspec = resolveExecutable(
      process.env.ComSpec ?? join(process.env.SystemRoot ?? 'C:\\Windows', 'System32', 'cmd.exe'),
    );
    const line = [exe, ...args].map(quoteCmdArg).join(' ');
    return { cmd: comspec, args: ['/d', '/s', '/c', `"${line}"`], options: { windowsVerbatimArguments: true } };
  }
  return { cmd: exe, args, options: {} };
}

/**
 * cmd.exe 参数加引号（只处理本工具会传的路径与选项：含空格或特殊字符时整体加双引号）。
 * @param {string} a
 * @returns {string}
 */
function quoteCmdArg(a) {
  if (/["%^&|<>]/.test(a)) throw new Error(`参数含 cmd.exe 特殊字符，拒绝执行：${a}`);
  return /[\s]/.test(a) ? `"${a}"` : a;
}
