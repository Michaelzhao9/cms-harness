# 访问规则

这个系统里“谁能看、谁能加、谁能改、谁能删”一条记录，以及“谁能进一个端”，都用同一种小语言写成规则。harness 拿出去以后，这些规则只剩下文字（在 `data/collections/<集合>.json` 的 `definition.access` 里，`data/collections.db`（内容放在系统自己数据库里的系统是 `data/app.db`）的 `_collections` 表里也有一份；端的在 `system.json` 的 `ends[].enter` 里），要新的后端照本文的意思去执行。

## 1. 规则写在哪里

集合定义里的 `access` 是一个对象，最多四项：

```json
{ "read": "public", "create": "members", "update": "owner", "delete": "record.owner == member.id and record.status == 'draft'" }
```

| 位置 | 管什么 | 不写时 | 可用的关键字 | 不是关键字时 |
|---|---|---|---|---|
| `read` | 谁能读线上记录（列表、单条、展开、搜索、变化、记录页） | `private` | `public`、`members`、`owner`、`private` | 整段是一条条件 |
| `create` | 谁能从网站上新增记录（新增的记录立刻上线，记下是谁加的） | `none` | `none`、`members`、`public` | 整段是一条条件 |
| `update` | 谁能从网站上改一条线上记录 | 没有人能改 | `public`、`members`、`owner`、`none` | 整段是一条条件 |
| `delete` | 谁能从网站上删一条线上记录 | 没有人能删 | `public`、`members`、`owner`、`none` | 整段是一条条件 |

- 值先去掉首尾空白再看。关键字区分大小写，只认小写。
- `update`、`delete` 写成空字符串或 `none`，等于不写：没有人能改/删。保存出来的定义里这两项不写就是“没有人”。
- `read`、`create` 写成空字符串不是“没有人”，而是一条写错的规则，定义保存不了。
- 端的进门条件 `enter`（`system.json` 里每个端的 `enter`）用的也是这门语言，见第 6 节。
- 说明：集合定义的 JSON Schema（`data/schema.json`）里，`read` 和 `create` 可以是一个关键字，也可以是一段文字（一条条件）；条件怎么写、什么意思，以本文为准。

### 谁不受规则约束

- 带有效 API 密钥（`Authorization: Bearer hc_…`）读内容的程序：看得到每个线上集合的全部线上记录，`read` 不管它，读的条件也不对它求值。
- 但内容 API 的写入（新增、修改、删除）不认密钥：只带密钥的写请求当作访客处理，要过 `create`/`update`/`delete`。
- harness 的后台管理员不经过这些规则（他们改的是草稿，发布后上线）。

## 2. 四个关键字

一条规则如果整段就是一个关键字，意思如下（在 `create` 位置只有 `none`、`members`、`public` 可用；在 `read` 位置见第 5.1 节）：

| 关键字 | 意思 |
|---|---|
| `public` | 谁都可以，包括没登录的访客 |
| `members` | 登录了的会员都可以；访客不行 |
| `owner` | 只有这条记录的主人可以：记录的主人（一个会员的编号，导出文件里是 `_owner`；在网站上新增的记录，主人是新增它的会员）等于当前会员的编号。没有主人的记录（`_owner` 为 null）谁也不是它的主人。只能用在有现成记录的地方（`read`、`update`、`delete`），不能用在 `create` 和端的进门条件里 |
| `none` | 谁都不行 |

## 3. 条件的写法

### 3.1 词

- 空白（空格、换行等）只用来分隔，没有别的意思。
- 名字：字母或 `_` 开头，后面是字母、数字、`_`（只认 ASCII）。
- 数字：`12`、`-3`、`2.5`。负号要紧贴数字；不能写 `.5` 或 `1.`。
- 文字：用单引号 `'…'` 或双引号 `"…"` 括起来；里面的 `\` 让紧跟的那个字符照字面算（`'it\'s'`）。
- 运算符和括号：`==` `=` `!=` `<` `<=` `>` `>=` `&&` `||` `!` `(` `)` `.` `[` `]` `,`。除此之外的字符都是错。
- 有特别意思的词：`and` `or` `not` `in` `true` `false` `null` `now` `today` `member` `record` `data` `it` `exists`，都只认小写。写在 `.` 后面时它们只是普通的名字（`record.data` 是字段 `data`）。
- 整条规则最长 {{rules::MAX_LEN}} 个字符。

### 3.2 语法

```text
规则     = 关键字 | 或式
或式     = 与式 { ("or" | "||") 与式 }
与式     = 非式 { ("and" | "&&") 非式 }
非式     = ("not" | "!") 非式 | 比较
比较     = 值
         | 值 比较符 值
         | 值 "in" "[" 值 { "," 值 } "]"
         | 值 "in" "member" "." "tags"
比较符   = "==" | "=" | "!=" | "<" | "<=" | ">" | ">="
值       = "(" 或式 ")" | 数字 | 文字 | "true" | "false" | "null" | "now" | "today"
         | 路径 | "exists" "(" 集合名 "," 或式 ")"
```

- 优先级从高到低：括号和值 → 比较（含 `in`）→ `not` → `and` → `or`。`and`、`or` 从左往右结合。
- `=` 和 `==` 一样。
- 比较不能连写：`a == b == c` 是错的，要写 `a == b and b == c`。
- `not record.x == 1` 是 `not (record.x == 1)`。
- `in [ … ]` 里至少 1 个、最多 {{rules::MAX_LIST}} 个值，用逗号隔开，最后一个后面不能再有逗号。
- 没有算术（没有 `+ - * /`），除了 `exists` 没有别的函数。

### 3.3 能引用的东西

| 写法 | 是什么 |
|---|---|
| `record.<字段>` | 这条线上记录里这个字段现在的值 |
| `record.id` | 记录的编号 |
| `record.owner` | 这条记录的主人的会员编号（导出文件里是 `_owner`；在网站上新增的记录是新增它的会员），没有就是 null。如果集合自己有一个叫 `owner` 的字段，`record.owner` 分不清指哪个，规则保存不了（关键字 `owner` 照样指记录的主人） |
| `data.<字段>` | 这次请求写完以后，这条记录这个字段会是的值（详见第 5 节）。字段必须是集合里声明了的 |
| `member` | 等于 `member.id` |
| `member.id`、`member.email`、`member.name` | 当前会员的编号、登录账号、显示的名字（`data/people.json` 里的 `id`、`account`、`name`） |
| `member.end` | 这个会员的账号属于哪个端（端的名字；网站本身的账号是空文字 `''`）。导出的 `data/people.json` 里是 `end` |
| `member.<属性>` | 会员的属性（`data/people.json` 里的 `attributes`）。属性名的规则同字段名；`id`、`email`、`name`、`password`、`password_hash`、`status`、`end`、`tags` 不能当属性名 |
| `<值> in member.tags` | 会员带的标签里有没有这个值。`member.tags` 只能紧跟在 `in` 后面用，不能单独用 |
| `it.<字段>`、`it.id`、`it.owner` | 只能写在 `exists(集合, 条件)` 的条件里，指那个集合里的一条记录 |
| `<路径>.<关联字段>.<字段>` | 沿一个单值关联字段走到它指向的那条线上记录，取那条记录的字段（也可以是 `.id`、`.owner`）。`record.`、`data.`、`it.` 后面都能走，但只能走一步 |
| `now` | 现在的时间（UTC），写成 `YYYY-MM-DDTHH:MM:SSZ` 的文字 |
| `today` | 今天的日期（UTC），写成 `YYYY-MM-DD` 的文字 |
| `true`、`false`、`null` | 真（就是数字 1）、假（就是数字 0）、没有值 |

访客（没登录的人）的 `member`、`member.*` 全都是 null，`<值> in member.tags` 对访客为假。

会员的标签：`member.tags` 就是 `data/people.json` 里这个人的 `tags`。原来存在会员属性 `tag` 里，是一段文字，按空白和 `、` `,` `，` `;` `；` `+` `/` `|` `\` 分开、去掉重复得到。

### 3.4 `exists`

`exists(memberships, it.member == member.id and it.org == record.org)`：集合 `memberships` 里至少有一条**线上**记录让条件为真。

- 第一个参数是集合名（可以是本集合）；条件里 `it` 指那个集合的一条记录，`record.*`、`data.*`、`member.*` 照常可用。
- `exists` 里不能再套 `exists`。
- 一条规则里，每个 `exists`、每次沿关联字段走一步，各算“往别处看一次”，一共最多 {{rules::MAX_REACH}} 次。

## 4. 怎样求值

规则的值是“真”“假”或“不知道”。**只有“真”放行**；“假”和“不知道”都不放行。

1. **没有值就是不知道。** 字段没有值、访客的 `member.*`、`read` 和 `delete` 里的 `data.*`、沿关联走到一条不在线的记录，这些都是 null。这样的值和任何东西用 `==` `!=` `<` `<=` `>` `>=` 比，结果都是“不知道”，`!=` 也一样（直接写 `null` 的比较除外，见下；单独当条件用时见第 3 条）。所以：
   - 访客面对 `record.owner == member.id`：不放行；面对 `record.owner != member.id`：也不放行。
   - `data.stars == record.stars` 在两边都没有值时不放行。
   - 要问“有没有值”，写 `x == null`（没有值时为真）或 `x != null`（有值时为真）。`null == null` 为真。`null` 不能用在 `<` `<=` `>` `>=` 两边（规则保存不了）。
   - `not` 一个“不知道”还是“不知道”。`and`、`or` 按三值逻辑：`假 and 不知道` 为假，`真 or 不知道` 为真，其余含“不知道”的为“不知道”。
2. **值的类型照存的 JSON 来。** 文字是文字，数字是数字，`true`/`false` 是 1/0，数组和对象是它们的 JSON 文字（例如多值字段 `["a","b"]`），没有这个键就是 null。比较时不做类型转换：数字和数字按大小比；文字和文字按字节比，区分大小写；数字和文字比时数字总是小于文字（所以 `'5' == 5` 为假）。例外：记录的编号和主人（`record.id`、`record.owner`、`it.id`、`it.owner`，沿关联取到的 `.id`、`.owner`）和像数字的文字比时，文字先当成数字，所以 `record.id == '5'` 对编号 5 的记录为真。
3. **单独一个值当条件**（如 `record.featured`）：不是 null、不是数字 0、也不是空文字 `''` 时为真，否则为假。没有值时是假，不是“不知道”：所以访客面对 `not member` 为真。
4. **布尔字段**：`record.done == true`、`record.done == false`、`record.done` 都可以用。
5. **日期**：日期字段存的是文字，和 `now`、`today` 按文字比较。`'2026-12-03T08:00:00Z' > '2026-12-03'` 为真（前面相同，更长的大）。
6. **多值字段**（`multiple: true` 的 select、media、relation）：`record.<字段>` 是整个数组的 JSON 文字，规则里没有“数组里含有某个值”的写法；`record.tags in ['a']` 比的是整个 JSON 文字，几乎不会为真。
7. **`x in [a, b]`** 等于 `x == a or x == b`；列表里可以有 `null`（等于 `x == null`）。
8. **`exists` 和关联** 只看线上记录（草稿、已删的都不算）。

## 5. 各个位置的细节

### 5.1 `read`

| 写法 | 带密钥的程序 | 登录的会员 | 访客 |
|---|---|---|---|
| `public` | 全部 | 全部 | 全部 |
| `members` | 全部 | 全部 | 不行（整个集合回答 401） |
| `owner` | 全部 | 只有自己是主人的记录 | 不行（401） |
| `private` | 全部 | 不行（403） | 不行（401） |
| 一条条件 | 全部（条件不求值） | 条件为真的记录 | 条件为真的记录（`member.*` 为 null） |

- `public`、`members`、`private` 是对整个集合说“能/不能”；条件则是对**每一条记录**问一遍，从不整体拒绝：不满足的记录就当它不存在。
- 条件里 `record.*` 是线上记录的值；`data.*` 永远是 null。
- 同一个范围用在所有读的地方：
  - **列表**：范围（`owner` 或条件）和调用方自己的筛选一起生效，`total` 只数看得到的。
  - **单条**（按编号读）：看不到的和不存在的一样回答 404。
  - **展开关联**（`expand`）：目标集合的 `read` 对每条目标记录分别判断，看不到的保持为编号。
  - **搜索**：每条命中按它所在集合的 `read` 判断，看不到的不出现。
  - **变化**（`/changes`、实时流）：同列表。用条件读的集合，调用方不带密钥时，带 `after` 的回答里 `removed` 是 null（不告诉谁离开了，免得透露它曾经在）；带密钥的照常告诉。用 `owner` 读的只看自己的记录的变化。
  - **记录页**和 `/_r/<编号>` 链接：看不到的和不存在的一样（`/_r/<编号>` 回答 404）。
- 只有写成关键字 `public` 的集合，列表、单条、变化接口的回答才带 `Access-Control-Allow-Origin: *`；用条件读的集合不带，哪怕条件对所有人都为真。（搜索接口另算，见 `CONTENT-API.md`。）

### 5.2 `create`

- `none`：不接受；`members`：登录的会员；`public`：谁都可以；或一条条件。
- 条件里不能用 `record.*` 和关键字 `owner`（还没有记录）；`data.<字段>` 是**校验、补上默认值、清洗之后**将要存下的那条记录的值；`member.*` 是提交的人（访客为 null，访客也会被问，条件可以只对某些内容放行访客）。
- `members` 或条件不放行时：访客回答 401（“请先登录再提交。”），会员回答 403。`none` 谁来都是 403。
- `single: true` 的集合（只有一条记录的单例）一律不接受新增。
- 新增的记录立刻上线，主人是提交的会员（访客提交的没有主人）。

### 5.3 `update`

- 记录必须是线上的。
- `record.*` 是**改之前**的线上记录；`data.*` 是**改之后**的整条记录（这次没送来的字段取原来的值）。
- 规则问两次，都要为真：一次在校验之前（原来存的内容上叠上送来的键），一次在校验、清洗之后（真正要存的内容）。清洗可能改掉规则在看的值，所以要再问一次。
- `owner`：记录的主人才能改；`members`：任何登录会员都能改任何一条；`public`：访客也能改。
- 不放行、或记录不存在、不在线：会员回答 403，访客回答 401，两种情况不区分，免得透露哪些记录存在。集合没有 `update` 规则，或校验之后那一次不放行，谁来都是 403。

### 5.4 `delete`

- 同 `update`，但没有要写的内容：`data.*` 是 null，规则只问一次。
- 规则放行之后，如果还有别的线上记录通过关联字段指着它，或者有线上记录、站点文件里有 `/_r/<编号>` 链接指着它，仍然不能删（409）。

## 6. 端的进门条件（`enter`）

每个端（`site/<端名>/` 下的页面和函数）有一个 `enter`，用的就是这门语言，只是没有“这条记录”：

- `public`（不写时就是它）：谁都能进，不求值。
- `members`：这个端认的账号登录了就能进。
- 其他：一条只关于来的人的条件。可以用 `member`、`member.*`、`<值> in member.tags`、`now`、`today`、`exists(集合, 条件)`（条件里用 `it.*` 和 `member.*`）；不能用 `record.*`、`data.*` 和关键字 `owner`。
- 不是 `public` 的端，访客一律要先登录，条件不会对访客求值（所以 `1 == 1` 这种条件也拦得住访客）；会员要条件为真才能进；条件求值出错也不让进。各种情况原来回答什么，见 `INTERFACE.md` 的“谁能进哪个端”。

## 7. 保存定义时就检查的

规则在集合定义保存时（端的条件在设置端时）就编译一遍，下面这些都会让它保存不了：

- 空规则；超过 {{rules::MAX_LEN}} 个字符；引号或括号没闭合；不认识的字符或名字；比较连写；两个条件之间缺 `and`/`or`。
- `record.<字段>`、`data.<字段>`、`it.<字段>` 里的字段在对应集合里不存在；`exists` 里的集合不存在。
- 沿不是单值关联的字段往下走，或走了不止一步。
- `exists` 里套 `exists`；往别处看超过 {{rules::MAX_REACH}} 次；`in [ ]` 是空的或超过 {{rules::MAX_LIST}} 个值。
- `null` 用在 `<` `<=` `>` `>=` 两边。
- `create` 里用 `record.*` 或 `owner`；端的条件里用 `record.*`、`data.*` 或 `owner`。
- 集合有名为 `owner` 的字段时用 `record.owner`。

## 8. 例子

```text
public
record.owner == member.id
record.status == 'published' or record.owner == member.id
member.role == 'teacher' and record.school == member.school
'editor' in member.tags
record.dept in ['sales', 'support']
record.publish_at <= now
data.status == record.status and data.owner_note != null
exists(memberships, it.member == member.id and it.org == record.org)
record.article.dept == member.dept
member.end == 'shop'
```
