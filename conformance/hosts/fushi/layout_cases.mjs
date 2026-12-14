// 本文件只含原创样例。基础样式使用本仓库锁定字体。
// 使用组合生成相邻标点、内边距、行宽与样式切换测试，避免维护大量重复页面。
/** @returns {Record<string, string>} */
export function layoutCases() {
  /** @type {Record<string, string>} */
  const cases = {};
  /** @param {string} name @param {string} css @param {string} body @param {boolean} ja */
  function page(name, css, body, ja) {
    cases[name] = '<!doctype html><html' + (ja ? ' lang="ja"' : '') + '><head><meta charset="UTF-8">' +
      '<link rel="stylesheet" href="__FONT_CSS__"><style>' + css + '</style></head><body>' +
      body + '</body></html>';
  }
  const rows = () => ['','short'].flatMap(k => ['', '山'].flatMap(start =>
    ['星','<span>雨</span>'].map(child => '<div>' + start + '<span><span> </span><a class="' + k + '">' +
      child + '</a><span class="tail">小川</span></span></div>'))).join('');
  const marks = ['）','。','、','（','ぁ','々','！','：','ー','石','A','\\u00a0','\\u2060'];
  page('atom-align',
    "body{font-family:\"FL Noto Sans JP\";margin:0;font-size:15px;line-height:21px}body{font-family:\"FL Noto Sans JP\";line-height:1.4} div{font-size:12.75px;font-weight:700} span{vertical-align:text-bottom} i{display:inline-block;width:6.375px;height:17.84375px;vertical-align:text-bottom;overflow:hidden}",
    "<div>風<span><i></i></span>海</div><div>山<i></i>波</div><div>山<span>波</span>水</div>", true);
  page('atom-edge',
    "body{font-family:\"FL Noto Sans JP\";margin:0;font-size:15px;line-height:21px}span{margin-right:3.75px} i{display:inline-block;width:15px;height:10px}section{width:50px}",
    "<section><a><span><i></i></span></a>桜</section>", true);
  page('atom-font',
    "body{font-family:\"FL Noto Sans JP\";margin:0;font-size:15px;line-height:21px}i{font-size:20px;padding:2px;border:1px solid black} div{font-size:15px;}",
    "<div><span><i>星</i></span></div><div><span>雨<i>山</i></span></div>", true);
  page('atomic-nested',
    "body{font-family:\"FL Noto Sans JP\";margin:0;font-size:15px;line-height:21px}div{width:66px} ruby{display:inline-block}",
    "<div>山水<ruby>空海</ruby>。雲</div><div>川水「<ruby>鳥風</ruby>」</div>", true);
  page('atomic-wrap',
    "body{font-family:\"FL Noto Sans JP\";margin:0;font-size:15px;line-height:21px}div{width:31px} span{display:inline-block;width:30px;height:10px}",
    marks.map(m => '<div><span></span>' + m + '花</div><div>花' + m + '<span></span></div>').join(''), true);
  page('bottom-marker',
    "body{font-family:\"FL Noto Sans JP\";margin:0;font-size:16px;line-height:24px}summary{font-size:13.25px;line-height:23.5px;padding:1.25px 2.5px;list-style-position:inside}summary::marker{content:\"\"}summary::before{content:\"◎\";font-size:.75em;vertical-align:bottom;margin-right:.25em}",
    "<details><summary><span>朝の空</span></summary></details>", true);
  page('bottom-plain',
    "body{font-family:\"FL Noto Sans JP\";margin:0;font-size:16px;line-height:24px}span {font-size:10px;vertical-align:bottom} i{display:inline-block;width:9px;height:30px;vertical-align:bottom}",
    "<div>林<span>風</span></div><div>波<span>港</span><i></i></div>", true);
  page('has-descendant',
    "body{font-family:\"FL Ahem\";margin:0;font-size:12px;line-height:18px}span:has([data-flag]){display:inline-block;margin-right:9px} span:has(> i[data-flag]){padding:2px} span:has(body i){padding:10px}",
    "<span><i data-flag>F</i></span><span><b><i data-flag>G</i></b></span>H", false);
  page('has-sibling',
    "body{font-family:\"FL Ahem\";margin:0;font-size:12px;line-height:18px}div{height:4px} div:has(+ .small){height:7px} div:has(~ .big > i){width:13px} div:has(> #none, > i){width:35px} .big{width:99px} div:has(:has(i)){padding:40px}",
    "<div></div><!--gap--><div class=\"small\"></div><div></div><div class=\"big\"><i>H</i></div>", false);
  page('indent',
    "body{font-family:\"FL Ahem\";margin:0;font-size:12px;line-height:18px}div{width:60px;word-break:break-all;text-indent:20%}.hang{margin-left:12px;text-indent:-1em}.right{direction:rtl}.center{text-align:center}",
    "<div class=\"hang\">ABCDEFGH</div><div>ABCD<br>EF</div><div class=\"right\">ABCDEFGH</div><div class=\"center\">AA</div>", true);
  page('indent-reset',
    "body {margin:0;font-family:\"FL Ahem\";font-size:12px;line-height:18px} div{width:80px;margin-left:20px;text-indent:-20px} ruby {display:inline-block} span {display:inline-block} ",
    "<div>AB<ruby>C</ruby><ruby>D</ruby>EF<ruby>G</ruby>HI</div><div>X<span>ABCD</span></div>", true);
  page('indent-vertical',
    "body{font-family:\"FL Ahem\";margin:0;font-size:12px;line-height:18px}div{writing-mode:vertical-rl;height:60px;word-break:break-all;text-indent:20%}",
    "<div>ABCDEF</div>", true);
  page('inline-ancestor',
    "body{font-family:\"FL Ahem\";margin:0;font-size:12px;line-height:18px}a{padding-top:1.5px}",
    "<span><a>GH</a></span>", true);
  page('marker',
    "body{font-family:\"FL Ahem\";margin:0;font-size:12px;line-height:18px}summary::marker{content:\"\"} summary::before{content:\"X\"} summary{list-style-position:inside}",
    "<details><summary><span>XX</span></summary></details>", true);
  page('middle',
    "body{font-family:\"FL Noto Sans JP\";margin:0;font-size:15px;line-height:1.4} span{font-size:1.2em;vertical-align:middle} .small{font-size:10px}.wide{font-family:\"FL Ahem\";font-size:20px}",
    "<div>空<span>海</span>林</div><div>石<span class=\"small\">山</span></div><div class=\"wide\">AB<span>CD</span></div>", true);
  page('parent-bounds',
    "body{font-family:\"FL Noto Sans JP\";margin:0;font-size:15px;line-height:21px}a{padding:1.5px}.top{padding:1.5px 0 0}.change{font-size:12px}",
    ['','top','change','top change'].flatMap(c => ['','風','<span>花</span>'].map(t =>
      '<div><span><a class="' + c + '">山</a>' + t + '</span></div>')).join(''), true);
  page('parent-matrix',
    "body{font-family:\"FL Noto Sans JP\";margin:0;font-size:15px;line-height:21px}a{padding:1.5px}.tail{margin-left:4px}",
    ['','<span></span>','<span> </span>','<span>風</span>','花'].flatMap(before =>
      ['','<span>雨</span>','<span class="tail">雨</span>'].map(after =>
        '<div><span>' + before + '<a>山</a>' + after + '</span></div>')).join(''), true);
  page('parent-rows',
    "body{font-family:\"FL Noto Sans JP\";margin:0;font-size:15px;line-height:21px}div{width:45px} a{padding:1.5px} .tail{margin-left:4px} .short{font-size:12px}",
    rows(), true);
  page('parent-wide',
    "body{font-family:\"FL Noto Sans JP\";margin:0;font-size:15px;line-height:21px}div{width:200px} a{padding:1.5px} .tail{margin-left:4px} .short{font-size:12px}",
    rows(), true);
  page('punct',
    "body{font-family:\"FL Ahem\";margin:0;font-size:12px;line-height:18px}body{font-family:\"FL Noto Sans JP\";font-size:15px;line-height:21px}",
    ['、','。','・','：','猫','？','！','※'].map(m =>
      '<div><span>山水</span><span><span>（<span>' + m + '</span>）</span></span></div>').join(''), true);
  page('punct-measure',
    "body{font-family:\"FL Noto Sans JP\";margin:0;font-size:16px;line-height:22px}div{width:89px}i{display:inline-block;width:16px;height:8px} ",
    "<div><span>山」</span><span>「</span><i></i><span>星空</span></div><div><span>空</span><span>。」「</span><i></i>森雲</div>", true);
  page('punct-trim',
    "body{font-family:\"FL Ahem\";margin:0;font-size:12px;line-height:18px}body{font-family:\"FL Noto Sans JP\";font-size:15px;line-height:21px}",
    ['','<span>青</span>','<span>夜</span><span></span>','<span>水。</span>','<span>風・</span>',
     '<span>池、</span>','<span>光」</span>','<span>「</span>'].map(p =>
      '<div>' + p + '<span>（<span>星</span>）</span></div>').join(''), true);
  page('punct-wrap',
    "body{font-family:\"FL Noto Sans JP\";margin:0;font-size:15px;line-height:21px}",
    ['）','］','｠','｝'].flatMap(end => ['（','［','｟','｛'].map(start =>
      '<div><span>晴<span>秋</span>' + end + '</span><span><span>' + start +
      '<span>風</span>・<span>星空</span>）</span></span></div>')).join(''), true);
  page('table-empty',
    "body{font-family:\"FL Ahem\";margin:0;font-size:12px;line-height:18px}article{position:relative;width:27px;height:19px}.layer{position:absolute;display:table;top:0;left:0;bottom:0;right:0}.normal{display:table;width:19px;height:17px}",
    "<article><span class=\"layer\"></span></article><div class=\"normal\"></div>", true);
  page('table-pct',
    "body{font-family:\"FL Noto Sans JP\";margin:0;font-size:15px;line-height:21px}article{position:relative;width:27.5px;height:19px}.layer{position:absolute;display:table;top:0;left:0;width:100%;height:100%}",
    "<article><span class=\"layer\"></span></article>", true);
  page('word-edge',
    "body{font-family:\"FL Noto Sans JP\";margin:0;font-size:15px;line-height:21px}div{width:52px} .keep{word-break:keep-all;padding:1.5px;font-size:12px} .right{margin-left:3.75px}",
    "<div>空<span><span> </span><span class=\"keep\"><span>山</span></span><span class=\"right\"><span>小川</span></span></span></div>", true);
  page('word-join',
    "body{font-family:\"FL Noto Sans JP\";margin:0;font-size:15px;line-height:21px}div{width:45px} .keep{word-break:keep-all}.tight{white-space:nowrap}.pads{padding:1.5px}.right{margin-left:3.75px}",
    ['keep','tight','pads','keep pads',''].flatMap(c => ['', 'right'].map(r =>
      '<div>空<span><span> </span><span class="' + c + '"><span>山</span></span><span class="' + r +
      '"><span>小川</span></span></span></div>')).join(''), true);
  page('word-shift',
    "body{font-family:\"FL Noto Sans JP\";margin:0;font-size:15px;line-height:21px}div{width:52px} .keep{word-break:keep-all}.all{word-break:break-all}.tight{white-space:nowrap}",
    ['keep','tight','all',''].map(c =>
      '<div>空 <span class="' + c + '">山</span><span>小川</span></div>' +
      '<div>水 <span>港</span><span class="' + c + '">青空</span></div>' +
      '<div>火 <span class="' + c + '">山青空</span></div>').join(''), true);
  page('empty-follow',
    "body{font-family:\"FL Ahem\";margin:0;font-size:12px;line-height:18px}a{padding:1.5px;border:1px solid blue} span{margin-left:2px}",
    "<span><a>AB</a><i></i></span>CD", false);
  page('space-follow',
    "body{font-family:\"FL Ahem\";margin:0;font-size:12px;line-height:18px}div{width:38px}a{padding:1.5px;border:1px solid blue}span{margin-left:2px}",
    "<div><span><a>AB</a><i> </i></span>CD</div>", false);
  page('overflow-margin',
    "body{font-family:\"FL Ahem\";margin:0;font-size:12px;line-height:18px}aside{border:1px solid}div{width:100px}p{margin:6px 0;height:20px}",
    "<aside><div style=\"overflow:auto\"><p></p></div></aside><aside><div style=\"overflow:hidden\"><p></p></div></aside><aside><div style=\"overflow:scroll\"><p></p></div></aside><aside><div style=\"overflow:visible\"><p></p></div></aside><aside><div style=\"overflow:clip\"><p></p></div></aside>", false);
  page('nested-contents',
    "body{font-family:\"FL Ahem\";margin:0;font-size:12px;line-height:18px}body{margin:8px} div{margin:12px 0} i{display:contents} span{display:block;height:8px}",
    "<div><i><span></span></i></div>", false);
  return cases;
}
