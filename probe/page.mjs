// 把输入嵌进页面，页面里算 Math.tanh 并把位模式写进 <pre>，用 --dump-dom 取回。
import { readFileSync, writeFileSync } from 'node:fs';
const hex = readFileSync('probe/inputs.txt', 'utf8').trim().split('\n');
const html = `<!doctype html><pre id=o></pre><script>
const hex=${JSON.stringify(hex)};
const dv=new DataView(new ArrayBuffer(8));
const out=[];
for (const h of hex) { dv.setBigUint64(0, BigInt('0x'+h)); const x=dv.getFloat64(0); dv.setFloat64(0, Math.tanh(x)); out.push(dv.getBigUint64(0).toString(16).padStart(16,'0')); }
document.getElementById('o').textContent='BEGIN\\n'+out.join('\\n')+'\\nEND';
</script>`;
writeFileSync('probe/page.html', html);
