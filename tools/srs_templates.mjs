// S1 本机适配器。只读 Fushi gen4 笔记类型的当前模板定义。严禁打印字段、ID 或原始异常。
// 对照 fushi_fsrs/src 下 gen4/{op,name}.rs、store/gen4/{pack,derive}.rs。
import { readdirSync, realpathSync } from 'node:fs';
import { isAbsolute, resolve } from 'node:path';
import { zstdDecompressSync } from 'node:zlib';

const maxBytes = 4 * 1024 * 1024;
function valid(ok) {
  if (!ok) throw new Error('模板记录格式不受支持');
}

// 只接受当前 UUID 形式的 Edit4。遇到新格式中止整批，不能默默漏掉模板。
export function templateSides(row) {
  valid(row.kind === 2 && row.fmt === 4 && [0, 2, 4, 6].includes(row.flags));
  const key = Buffer.from(row.key);
  valid(key.length === 17 && key[0] === 3);
  let body = Buffer.from(row.body);
  valid(body.length <= maxBytes);
  if (row.flags & 2) {
    const length = body.readUInt32LE();
    valid(length > 0 && length <= maxBytes);
    body = zstdDecompressSync(body.subarray(4), { maxOutputLength: length });
    valid(body.length === length);
  }
  // 笔记类型 + UUID 实体 + tmplDef 键 + 编辑标志 + 无符号变长长度 + JSON。
  valid(body[0] === 2 && body[1] === 0 && body.subarray(18, 35).equals(key));
  valid(body[35] === 0);
  let pos = 36, length = 0;
  for (let shift = 0; ; shift += 7) {
    valid(shift <= 21 && pos < body.length);
    const byte = body[pos++];
    length += (byte & 127) * 2 ** shift;
    if (byte < 128) break;
  }
  valid(length === body.length - pos);
  const data = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(body.subarray(pos)));
  if (data === null || data.deleted === true) return [];
  valid(typeof data.front === 'string' && typeof data.back === 'string');
  return [data.front, data.back].map(text => Buffer.from(text, 'utf8'));
}

// 只替换 fld: 后的 UUID，保留模板其他字节。跨集合不可复用别名。
export function canonicalSide(side, lookup) {
  return Buffer.from(side.toString('utf8').replace(/fld:([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})(?![0-9a-f-])/g, (raw, id) => {
    const canon = lookup(Buffer.from(id.replaceAll('-', ''), 'hex'));
    if (!canon) return raw;
    valid(canon.length === 16);
    return 'fld:' + Buffer.from(canon).toString('hex').replace(/^(........)(....)(....)(....)(............)$/, '$1-$2-$3-$4-$5');
  }));
}

export async function readTemplates(root, canonical = false) {
  valid(typeof root === 'string' && isAbsolute(root));
  const dir = realpathSync(root);
  valid(readdirSync(dir, { withFileTypes: true }).some(e => e.isFile() && e.name === 'srs4.db'));
  const { DatabaseSync } = await import('node:sqlite');
  const db = new DatabaseSync(resolve(dir, 'srs4.db'), { readOnly: true });
  try {
    db.exec('PRAGMA query_only=ON; PRAGMA trusted_schema=OFF');
    // R_WINNER = 2，NoteType = 2，tmplDef 前缀 = 3。只看模板，不读取笔记和复习记录。
    const aliases = canonical ? db.prepare('SELECT canon FROM alias_ix WHERE col=? AND id=?') : null;
    const rows = db.prepare("SELECT r.key, " + (canonical ? "r.col, " : "") + "o.kind, o.fmt, o.flags, o.body FROM reg_ix r " +
      "JOIN ops o ON r.k=o.k WHERE r.ekind=2 AND r.state=2 AND substr(r.key,1,1)=x'03'");
    const sides = [];
    let deleted = 0, total = 0;
    for (const row of rows.iterate()) {
      const pair = templateSides(row);
      if (!pair.length) deleted++;
      for (const side of pair) {
        total += side.length;
        valid(total <= 64 * 1024 * 1024 && sides.length < 10000);
        sides.push(aliases ? canonicalSide(side, id => aliases.get(row.col, id)?.canon) : side);
      }
    }
    return { sides, deleted };
  } finally {
    db.close();
  }
}
