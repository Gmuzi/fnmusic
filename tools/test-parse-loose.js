// parseLoose 回归测试：验证"能解析酷我的单引号 JSON"且"绝不执行代码"
// 用法：node tools/test-parse-loose.js
const fs = require('fs');
const path = require('path');

const file = path.join(__dirname, '..', 'ui', 'search-online.js');
const src = fs.readFileSync(file, 'utf8');
const a = src.indexOf('const LOOSE_MAX');
const b = src.indexOf('function kuwoQuality');
if (a < 0 || b < 0) throw new Error('未能从 search-online.js 抽取 parseLoose 段');
const code = src.slice(a, b);
const parseLoose = new Function(code + '\nreturn parseLoose;')();

let pass = 0, fail = 0;
const brief = (v) => { const s = JSON.stringify(v); return s && s.length > 200 ? s.slice(0, 200) + '…' : s; };
function eq(name, got, want) {
  const ok = JSON.stringify(got) === JSON.stringify(want);
  if (ok) { pass++; } else { fail++; console.log('FAIL ' + name + '\n  got  ' + brief(got) + '\n  want ' + brief(want)); }
}

// 1) 标准 JSON 仍走快路
eq('标准 JSON', parseLoose('{"a":1,"b":[true,null]}'), { a: 1, b: [true, null] });

// 2) 酷我真实形态：单引号 + 单引号键
const kuwo = "{'abslist':[{'ARTIST':'周杰伦','ALBUM':'叶惠美','NAME':'晴天','MUSICRID':'MUSIC_123','DURATION':'269','FORMATS':'MP3H|MP3128'}],'total':'1'}";
eq('酷我单引号', parseLoose(kuwo), {
  abslist: [{ ARTIST: '周杰伦', ALBUM: '叶惠美', NAME: '晴天', MUSICRID: 'MUSIC_123', DURATION: '269', FORMATS: 'MP3H|MP3128' }],
  total: '1'
});

// 3) 裸键名（部分接口返回不带引号的键）
eq('裸键名', parseLoose("{abslist:[{name:'x'}],total:2}"), { abslist: [{ name: 'x' }], total: 2 });

// 4) 字符串里的转义与引号
eq('转义', parseLoose("{'n':'it\\'s a \\\"test\\\"','u':'\\u4e2d'}"), { n: 'it\'s a "test"', u: '中' });

// 5) 中文/全角符号不破坏解析
eq('中文', parseLoose("{'NAME':'那天下雨了（Live）'}"), { NAME: '那天下雨了（Live）' });

// 6) 空/垃圾输入
eq('空串', parseLoose(''), null);
eq('null', parseLoose(null), null);
eq('纯文本', parseLoose('Service Unavailable'), null);
eq('截断', parseLoose("{'a':1"), null);

// 7) 安全：任何代码片段都不得被执行
let pwned = 0;
global.__pwn = () => { pwned++; };
const attacks = [
  "__proto__",
  "(()=>{__pwn();return 1})()",
  "{'a': (__pwn(), 1)}",
  "{'a': 1};__pwn();({'b':2})",
  "(function(){__pwn()})()",
  "{'a': `x`}",
  "{'a': /re/}",
  "{'a': this}",
  "{'a': new Date()}",
  "{'a': __pwn()}",
  "{'a': [1,2,3].map(__pwn)}",
];
for (const s of attacks) {
  const r = parseLoose(s);
  if (r !== null) { fail++; console.log('FAIL 攻击载荷被解析成对象: ' + s + ' -> ' + JSON.stringify(r)); }
}
if (pwned !== 0) { fail++; console.log('FAIL 有代码被执行，pwned=' + pwned); } else { pass++; }

// 8) 原型污染防护
const pp = parseLoose("{'__proto__':{'polluted':1},'a':1}");
if (pp && ({}).polluted === 1) { fail++; console.log('FAIL 原型被污染'); } else { pass++; }

// 9) 深度上限：不栈溢出、返回 null
let deep = '';
for (let i = 0; i < 5000; i++) deep += '[';
eq('超深嵌套', parseLoose(deep), null);

// 10) 超长响应直接拒绝（走宽松解析路径）
eq('超大响应', parseLoose('[' + "'1',".repeat(2 * 1024 * 1024) + "1]"), null);

console.log(`\n${pass} passed, ${fail} failed`);
process.exit(fail ? 1 : 0);