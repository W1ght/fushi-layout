// 用同一页面在各次视口变更后的第二个动画帧读取日志，不借助真实时间延迟。
import { Cdp, createPageTarget, launch, navigateAndWaitLoad } from '../../../conformance/reference/extract.mjs';
import { rmSync } from 'node:fs';

const { proc, transport, profile } = await launch(process.env.FL_CHROME, 30000);
try {
  const cdp = await Cdp.connect(transport, 30000);
  const targetId = await createPageTarget(cdp);
  const { sessionId: sid } = await cdp.send('Target.attachToTarget', { targetId, flatten: true });
  const send = (method, params = {}) => cdp.send(method, params, sid);
  await send('Page.enable');
  await send('Runtime.enable');
  const log = [];
  const touch = process.argv[3] === '--media-touch';
  if (touch) await send('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 5 });
  const media = touch || process.argv[3] === '--media';
  const file = media ? '../../../conformance/corpus/dict/mdx/media-queries-match-media.html' : './viewport.html';
  const result = media ? 'queries.map(q => [q, Number(matchMedia(q).matches)])'
    : "[document.getElementById('log').textContent, devicePixelRatio, dense.matches]";
  for (const [width, height, deviceScaleFactor] of JSON.parse(process.argv[2])) {
    await send('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor, mobile: false });
    if (!log.length) await navigateAndWaitLoad(cdp, sid, new URL(file, import.meta.url).href);
    const row = await send('Runtime.evaluate', {
      expression: `new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done(${result}))))`,
      awaitPromise: true, returnByValue: true,
    });
    if (row.exceptionDetails) throw new Error(row.exceptionDetails.text);
    log.push(row.result.value);
  }
  process.stdout.write(JSON.stringify(log));
  cdp.ws.close();
} finally {
  proc.kill();
  await new Promise(ok => proc.exitCode !== null ? ok() : proc.once('exit', ok));
  try { rmSync(profile, { recursive: true, force: true }); } catch { /* Windows 可能暂时持有文件。 */ }
}
