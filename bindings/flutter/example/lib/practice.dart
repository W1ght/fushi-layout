/// 原创示例。脚本只负责输入反馈、滚动反馈和申请翻面，答案页由 Dart 选择。
const practiceStyle = '''
<!doctype html><meta charset="utf-8"><link rel="stylesheet" href="fonts.css">
<style>
body {margin:0;padding:28px;color:#223949;font:17px/1.7 var(--fl-font-han-simplified);background:#fcfcfa}
small {font-size:14px;color:#52716e}
h1 {font-size:40px;line-height:1.35;margin:20px 0 12px}
button,input {font:inherit;box-sizing:border-box;width:100%;border-radius:8px;padding:10px 16px}
input {background:white;color:#223949;border:1px solid #68857d;height:54px}
button {background:#155e55;color:white;border:0;cursor:pointer}
#feedback {min-height:32px;margin:10px 0 22px;color:#155e55}
article {margin:28px 0;border-top:1px solid #c3d3ce;padding-top:16px}
</style><body>
''';

const practiceFront = '''$practiceStyle
<small>日语练习　/　读音</small>
<h1>春</h1>
<p>用平假名写出这个字的读音。</p>
<input id="reading" type="text" aria-label="读音">
<div id="feedback">点按输入框作答</div>
<button id="answer">显示答案</button>
<script>
const field=document.getElementById('reading');
field.addEventListener('input',()=>document.getElementById('feedback').textContent=
  field.value ? '已输入　'+field.value : '点按输入框作答');
document.getElementById('answer').onclick=()=>pycmd('showAnswer');
</script>
''';

const practiceBack = '''$practiceStyle
<small>日语练习　/　答案</small>
<h1>春　はる</h1>
<p>春天，四季之首。</p>
<p id="progress">向下滚动阅读例句</p>
<article>春の風が吹く。<p>春风吹来。</p></article>
<article>今年の春は暖かい。<p>今年春天很暖和。</p></article>
<article>春になると、庭に花が咲く。<p>一到春天，院子里的花就开了。</p></article>
<article>次の春、また会いましょう。<p>下个春天，我们再见吧。</p></article>
<script>
window.addEventListener('scroll',()=>document.getElementById('progress').textContent=
  '已滚动 '+Math.round(window.scrollY)+' px');
</script>
''';
