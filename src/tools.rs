//! The single write path: every operation is a tool, called through `call`.
//! Adding a tool = one `args` struct, one `spec::<Args>(..)` entry in `specs`, one arm in `dispatch`.

use crate::auth::{Actor, Scope};
use crate::changes::{self, Target};
use crate::query::{self, Query};
use crate::schema::{check_view, normalize, project, Action, CollectionDef, FieldDef, FieldType, ViewDef, MAX_NOTES};
use crate::App;
use crate::db::{Connection, OptionalExtension};
use schemars::JsonSchema;
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use std::sync::OnceLock;

pub struct ToolSpec {
    pub name: &'static str,
    pub scope: Scope,
    pub description: &'static str,
    pub schema: Value,
}

fn spec<T: JsonSchema>(name: &'static str, scope: Scope, description: &'static str) -> ToolSpec {
    let mut settings = schemars::generate::SchemaSettings::draft2020_12();
    settings.inline_subschemas = true;
    let schema = settings.into_generator().into_root_schema_for::<T>();
    ToolSpec { name, scope, description, schema: serde_json::to_value(schema).expect("schema is valid JSON") }
}

pub fn specs() -> &'static [ToolSpec] {
    static SPECS: OnceLock<Vec<ToolSpec>> = OnceLock::new();
    SPECS.get_or_init(|| {
        vec![
            spec::<NoArgs>("list_collections", Scope::Read, "列出所有集合（不含已删除的），带状态和记录数。"),
            spec::<NameArgs>("get_collection", Scope::Read, "查看一个集合的定义（有草稿时返回草稿）、状态和记录数。"),
            spec::<CreateCollection>("create_collection", Scope::Structure, "新建集合草稿：名字、标题和字段列表。发布后才对外生效。"),
            spec::<UpdateCollection>("update_collection", Scope::Structure, "修改集合草稿：标题、谁能看（read：public 公开 / members 登录会员 / owner 每个会员只看自己的 / private 仅后台）、谁能从网站提交（create：none / members / public，提交即上线并记下提交人）、增加/修改/删除字段。会员相关的规则要先用 set_member_login 打开会员登录。"),
            spec::<DeleteCollection>("delete_collection", Scope::Structure, "删除集合草稿；从未发布的集合直接消失，已发布的待发布时才真正删除。"),
            spec::<CreateRecord>("create_record", Scope::Write, "新建记录草稿：集合名和字段值（data）。发布后才对外生效。"),
            spec::<UpdateRecord>("update_record", Scope::Write, "修改记录草稿：只需传要改的字段，null 表示清空该字段。"),
            spec::<DeleteRecord>("delete_record", Scope::Write, "删除记录；从未发布的记录直接消失，已发布的待发布时才真正删除。"),
            spec::<GetRecord>("get_record", Scope::Read, "按编号读取一条记录（有草稿时返回草稿）和状态。"),
            spec::<QueryRecords>("query_records", Scope::Read, "查询集合的记录（草稿视图）。filter 和 sort 可以用任何字段；filter 写 {\"字段\": 值} 或 {\"字段\": {\"gte\": 值}}，运算符有 eq、ne、gt、gte、lt、lte、contains（文字包含），in（几个值之一：{\"status\": {\"in\": [\"待发货\", \"已付款\"]}}）和 null（true 是没填的，false 是填了的）；status 只看某几种状态的记录；owner 只看某个会员从网站提交的。每条结果带 owner（提交它的会员，后台加的是 null）和 updated_at。集合很大（几十万条）时传 total: false，不数总数，只回答 more（后面还有没有），快得多；live: true 看线上的样子（不是草稿）。"),
            spec::<ChangeRecords>("change_records", Scope::Write, "一次改很多条记录（草稿，发布后生效）：按 filter、status、search、owner 或 ids 选出记录（写法和 query_records 一样，不写就是整个集合；“最旧的 2000 条”这种加 sort 和 limit），再用 set 给它们同样的值（{\"status\": \"已发货\"}，null 是清空），或者用 script 按每条记录算出新值（一个 JavaScript 函数，参数是一条记录的字段和 id，返回要改的字段，不改这条就返回 null：r => ({ price: Math.round(r.price * 90) / 100 })，也可以拿两个字段比：r => r.total !== r.qty * r.price ? { total: r.qty * r.price } : null；script 里只能算，不能读写数据），或者 delete: true 把它们都标成待删除，或者 owner_to: 会员编号 把它们转给那个会员（也是草稿：发布以后才是他的；撤回一次发布不会把提交人改回去）。注意它只改数据：函数里的业务逻辑（比如取消订单时把库存放回去）不会跟着跑，要一起做就另外算好、一起改。符合条件的全部一起改，一次最多 10000 条，多了就分段（filter 也能用 id，比如 {\"id\": {\"lt\": 5000}}，或者按时间）；每一条都先检查，有一条不合格就一条都不改，错误里说是哪一条。返回 matched（选中多少条）、changed（真的改了多少条）、sample（几条改前改后的样子，说给管理员听）和 publish_targets：发布时把它原样放进 publish 的 targets。"),
            spec::<AggregateRecords>("aggregate_records", Scope::Read, "汇总一个集合：符合条件的有多少条（count），数字字段的总和（sum）、平均（avg）、最小（min）、最大（max），可以按某个字段分组（group_by）：一次最多列 100 组（group_limit 可以要到 1000），从大到小；group_total 是一共有多少组，比列出来的多就说明没列完，用 group_offset 接着取，不要把列出来的当成全部去加总。筛选条件和 query_records 一样（filter、status、search）。回答“这个月卖了多少”“每种状态各有几单”这类问题时用它，不要把记录全读出来自己数。"),
            spec::<Search>("search", Scope::Read, "全文搜索已发布的记录（中文、英文都行），按相关度排序，返回集合、编号和命中的一小段文字。网站页面里用模板函数 search(q, collection=..., limit=...) 做站内搜索，访客只会搜到自己能看的内容。"),
            spec::<SchedulePublish>("schedule_publish", Scope::Publish, "定时发布：到了时间按普通发布的流程和检查上线，记在发布记录里，发布人是你。at 是时间，tz_offset_minutes 是这个时间所在时区比 UTC 快多少分钟（北京时间 480，默认 0 即 UTC）。不传 targets 就发布到时所有待发布的改动。"),
            spec::<NoArgs>("list_schedules", Scope::Read, "列出等待中的定时发布和最近执行过的定时发布（时间是 UTC）。"),
            spec::<IdArgs>("cancel_schedule", Scope::Publish, "取消一个还没执行的定时发布。"),
            spec::<SetTranslation>("set_translation", Scope::Write, "写一条记录在某种语言里的翻译（草稿，发布后生效）：只传要翻译的文字字段；也可以给这种语言单独的网址名 slug，或用 hide 让它在这种语言里不出现。翻译会记下照着哪个版本的原文译的，原文以后改了，这段翻译就会标成过期。"),
            spec::<TranslationStatus>("translation_status", Scope::Read, "每种语言的翻译情况：哪些记录缺翻译、哪些因为原文改过而过期。翻译前先看这个。"),
            spec::<NoArgs>("list_pending", Scope::Read, "列出所有待发布的改动：改了什么、谁改的、波及多少记录。一个集合里待发布的记录超过 20 条时合成一行（target 是 records:集合名，带新建、修改、删除各几条和改了哪些字段），发布时就用这个 target。"),
            spec::<Publish>("publish", Scope::Publish, "把待发布的改动发布上线：全部，或只发 targets 里列出的几项。发布前整体检查，不通过就什么都不上线。"),
            spec::<TargetArgs>("list_versions", Scope::Read, "列出一个对象的发布历史（最近 30 个版本）。target 形如 record:12、collection:news。"),
            spec::<RestoreVersion>("restore_version", Scope::Write, "把一个历史版本放回草稿，不会直接上线；发布后才生效。已删除的对象也能这样找回。"),
            spec::<DiscardDraft>("discard_draft", Scope::Write, "丢弃一个对象的草稿或待删除标记，回到线上版本；从未发布过的对象会直接消失。target 写 records:<集合> 是丢掉这个集合所有记录的草稿（比如 change_records 改的那一批不要了）。"),
            spec::<ListReleases>("list_releases", Scope::Read, "最近的发布：编号、谁发布的、说明、时间、改了几样。网站上访客、会员、函数直接写的不算在里面，all: true 才一起列。要撤回某一次发布，先在这里找到它的编号。"),
            spec::<UndoRelease>("undo_release", Scope::Write, "撤回一次发布：把那次发布改动的每一样东西放回它之前的样子（草稿，发布后才生效）：那次新建的标成待删除，那次删掉的找回来。那次之后又被改过的、正有草稿等着发布的不动，列在 left 里，说给管理员听。返回 put_back（放回了什么）、left 和 publish_targets：发布时把它原样放进 publish 的 targets。"),
            spec::<NoArgs>("list_views", Scope::Read, "列出所有界面声明（不含已删除的），带状态；有草稿时返回草稿定义。"),
            spec::<SetView>("set_view", Scope::Structure, "新建或修改界面草稿：它基于哪个集合、显示哪些列、可过滤和排序的字段、允许的操作。发布后才生效。"),
            spec::<DeleteView>("delete_view", Scope::Structure, "删除界面草稿；从未发布的界面直接消失，已发布的待发布时才真正删除。"),
            spec::<NoArgs>("get_site_notes", Scope::Read, "读取站点说明（有草稿时返回草稿）和状态。"),
            spec::<SetSiteNotes>("set_site_notes", Scope::Structure, "修改站点说明草稿：一段给对话模型看的文字，最多 20000 个字符。发布后才生效。"),
            spec::<NoArgs>("get_site_settings", Scope::Read, "读取网站的前端设置：import_map（浏览器里 import 的包从哪个网址加载）和 script_origins（网站允许加载脚本的其他来源，默认 https://esm.sh）。"),
            spec::<SetSiteSettings>("set_site_settings", Scope::Structure, "修改网站的设置（草稿，发布后生效）：name 是站点名称（网页标题、内置页面和后台都用它），import_map、script_origins 管前端脚本。只传要改的项，传 null 恢复默认。例：用 React 时 import_map 设为 {\"imports\": {\"react\": \"https://esm.sh/react@19\", \"react/jsx-runtime\": \"https://esm.sh/react@19/jsx-runtime\", \"react-dom/client\": \"https://esm.sh/react-dom@19/client\"}}。"),
            spec::<SetMemberLogin>("set_member_login", Scope::Structure, "打开或关闭网站的会员注册和登录（草稿，发布后生效）。打开后网站有 /account/signup、/account/login 页面和 /api/v1/members/* 接口；退出登录是 POST /account/logout，页面里写成 <form method=\"post\" action=\"/account/logout\"><button>退出</button></form>，写成链接是打不开的；模板里 member 是当前登录的会员；后台左边会自动出现「用户管理」，关闭后它自动消失；要改它的样子，用 set_view 并写 collection: \"_members\"（字段 email、name、status、created_at、last_login）。网站要做登录功能时用它，不要自己建会员集合。"),
            spec::<CheckPage>("check_page", Scope::Read, "检查草稿里的一个页面，就像预览会显示的那样：渲染有没有报错（带原因）、站内链接和引用的文件有没有指向不存在的地方、标题和各级小标题，以及该补的东西（没有 title、没有 viewport、图片没有 alt 等）。还有线上不会执行的东西（will_not_work：写在页面里的脚本、标签上的 onclick、来自没被允许的网站的脚本和样式，每条带着怎么改）。写完或改完页面后调用它，ok 不是 true 就先修好。path 是页面的网址，比如 / 或 /about。member 让它以某个会员的身份看这个页面，会员不必真的存在（{\"name\": \"王老师\", \"kind\": \"teacher\"}）；door 是这个人上线后在这个端门口会遇到什么：open、login（被带去登录）或 refused（被拒绝）。"),
            spec::<RunFunction>("run_function", Scope::Read, "试运行草稿里的一个服务器端函数，什么都不会真的写入：返回它的回答（status、body）、console.log 的内容和出错原因。函数是 _fn 文件夹下的站点文件，网址去掉扩展名：_fn/add.js 是 /_fn/add，teacher/_fn/grade.js 是 /teacher/_fn/grade。写完函数先用它试一遍。method 默认 GET；body 是请求内容；member_id 让它以某个已有的会员的身份运行，member 给一个假想的会员（{\"email\": \"t@example.com\", \"kind\": \"teacher\"}），还没有人注册时就能试。函数在一个端里时，先过这个端的门：进不去的人得到的是门的回答（401 或 403），和线上一样。headers 是请求头（req.headers），raw 是请求内容的原文（req.raw），要验别的服务发来的签名时用它们来试。timer: true 让它像定时任务那样被调用（req.method 是 \"TIMER\"，有 req.timer，没有会员，不过端的门），这时 path 可以是没有网址的文件（/_fn/_jobs/sweep）。函数里除了 db、reply、notify，还有 crypto（randomUUID、random(n)、sha256、hmac、equal）、services（调搭建者登记的外部服务：call、hmac、sign、verify；试运行不会真的发请求，hmac、sign 给的是假签名）和 req.headers、req.raw、req.ip；函数文件可以 import 别的函数文件（import { x } from \"./_lib.js\"，相对路径、写出扩展名，只能是 _fn 文件夹里的 .js、.mjs、.ts），名字或所在文件夹以 _ 开头的是模块，没有网址，只给别的函数引入或给定时任务调用。"),
            spec::<FunctionLog>("function_log", Scope::Read, "线上的函数最近出错或写了日志的运行：时间、网址、状态、用时、出错原因、console.log 的内容。path 只看某一个函数。"),
            spec::<NoArgs>("list_ends", Scope::Read, "列出这个环境里的端：第一个是网站本身（name 为空，网址 /），其余每个端是一个有名字的文件夹（文件写在 <name>/ 下，网址 /<name>/），带标题、谁能进（enter）、状态和文件数。"),
            spec::<SetEnd>("set_end", Scope::Structure, "新建或修改一个端（草稿，发布后生效）。不同的人要用不同的界面时（学生端、老师端、门店端），给每一种人建一个端：name 是它的文件夹名和网址（/<name>/），title 是给人看的名字，enter 是谁能进：public（默认）、members（登录的会员都能进）或一句只看会员的条件，比如 member.kind == 'teacher'（属性用 set_member_data 设）；没登录的访客会被带去登录，不符合条件的会员会被拒绝，端里的页面和函数不用自己检查。端的页面用 write_site_file 写在 <name>/ 下，比如 teacher/index.html。数据是整个环境共用的，各个端读写同一批集合。"),
            spec::<DeleteEnd>("delete_end", Scope::Structure, "删除一个端，连同它文件夹里的所有文件（草稿，发布后才真正删除）。"),
            spec::<NoArgs>("list_services", Scope::Read, "列出搭建者在 设置 → 外部服务 里登记的外部服务：name（函数里 services.call、services.hmac、services.sign、services.verify 用它）、base（请求只能发到这个地址下面）、auth（密钥怎么加到请求上：bearer、header、query、basic，或 none 不自动加）、has_key（填了密钥没有）、can_sign（有签名用的私钥）、can_verify（有验签用的公钥）、note。密钥本身谁也看不到，你也不能登记或修改外部服务：缺的请管理员去设置里登记。"),
            spec::<NoArgs>("list_timers", Scope::Read, "列出定时任务：名字、调用哪个函数（path）、多久一次（every_minutes，每天定点的还有 at 和 tz_offset_minutes）、状态，以及上一次运行的时间（UTC）和有没有出错（last_run；出错的原因用 function_log 看）。last_run 里还有 ms（这一轮用了多少毫秒）、slices（这一轮调了几次，一轮最多 20 次）和 unfinished（这一轮用完了还没做完：一轮接一轮都是 true，说明活来得比做得快，要让每次多做一些，或者让它跑得更勤）。"),
            spec::<SetTimer>("set_timer", Scope::Structure, "新建或修改一个定时任务（草稿，发布后才开始跑）：让环境自己每隔一段时间调用一个函数，不用等访客来。到点要做的事用它：超时没付款的订单放回库存、每月结账、要分批做完的清理。path 是要调用的函数；不想让外面的人调到，就把文件放在名字以 _ 开头的文件夹里（_fn/_jobs/sweep.js，path 写 /_fn/_jobs/sweep）。every_minutes 是每隔多少分钟一次（最少 1）；每天定点跑的写 every_minutes: 1440，加上 at（\"03:00\"）和 tz_offset_minutes（北京时间 480）。函数被调用时 req.method 是 \"TIMER\"，req.timer 是 {name, due}（due 是这一次该跑的时间，UTC），没有会员，也不过端的门；时间、内存、读写次数的上限和事务规则与平时一样。一次做不完的事分批做：函数返回 {again: true} 会马上再被调用，一轮最多 20 次，还没做完的下一轮（约半分钟后）接着做。服务器停过以后，错过的不补跑，只跑一次。先用 run_function 加 timer: true 试。最多 20 个。"),
            spec::<SetRoutine>("set_routine", Scope::Structure, "让助手到点自己做一件事（例行任务）：instruction 是到点交给助手的那句话，按 every_minutes、at、tz_offset_minutes（每周的再加 weekday）的时间运行，以设它的管理员的身份。是草稿，发布后才开始跑。做出来的改动默认生成发布申请等人同意；管理员在对话里亲口说了做完直接发布，publish 写 direct，approval 写他那句原话。只有管理员能设。"),
            spec::<NoArgs>("list_routines", Scope::Read, "列出例行任务：名字、交给助手的话、时间、发布方式、谁设的、状态。"),
            spec::<DeleteRoutine>("delete_routine", Scope::Structure, "删掉一个例行任务（草稿，发布后才停）。"),
            spec::<DeleteTimer>("delete_timer", Scope::Structure, "删除一个定时任务（草稿，发布后才停止运行）。"),
            spec::<ListMembers>("list_members", Scope::Read, "列出网站的注册会员（不含密码）：可按状态 active/disabled 和关键词筛选。"),
            spec::<SetMemberData>("set_member_data", Scope::Write, "给一个会员设属性（立即生效）：属性是你自己定的键值，比如 {\"kind\": \"teacher\", \"class\": 3}，系统不管它的含义。规则里用 member.kind 读它（集合的 update、delete 规则，端的进门条件），页面模板里是 {{ member.kind }}，函数里是 req.member.kind。给出的键被修改，值写 null 是去掉，其余不动。会员自己改不了属性。"),
            spec::<SetMemberStatus>("set_member_status", Scope::Write, "停用或恢复一个会员（立即生效）：停用后他不能登录，已登录的会话也会失效。"),
            spec::<UploadMedia>("upload_media", Scope::Write, "上传图片或 PDF（base64，最大 5 MB）：返回 /uploads/ 路径，可填进 media 字段；图片还返回存下来的宽、高和字节数。照片不用先处理：存的时候会自动扶正、去掉拍摄地点等信息、把最长边缩到 2560 以内并压缩。"),
            spec::<NoArgs>("list_site_files", Scope::Read, "列出网站的源文件：状态、字节数和行数（有草稿时按草稿）。不含内容，读内容用 get_site_file。"),
            spec::<PathArgs>("get_site_file", Scope::Read, "按路径读一个网站文件：内容（有草稿时返回草稿）和状态。"),
            spec::<WriteSiteFile>("write_site_file", Scope::Structure, "新建或替换一个网站文件的草稿，发布后上线。最多 2000 个文件。路径：相对路径，字母（区分大小写）、数字和 . _ / -，不能有 ..，最长 200 个字符，不能在 admin/ api/ uploads/ _hc/ 下，也不能叫 mcp。文本文件（html css js mjs jsx ts tsx json svg txt md xml webmanifest map）：content 是文字，最大 1 MB。二进制文件（png jpg jpeg gif webp avif ico woff woff2 ttf otf mp4 webm）：content 是标准 base64，解码后最大 5 MB。`.html` 是 minijinja 模板，按路径访问（/about 对应 about.html 或 about/index.html），可以 extends 或 include 其他文件，用 collection(名字, filter?, sort?, limit?, offset?) 和 record(集合, 编号) 读线上内容，还有 site、request、member。`.jsx/.ts/.tsx` 会转换后提供（去掉 TypeScript，JSX 走 react/jsx-runtime）。写入时检查语法。用户在画板上手动调整过的元素（get_site_file 返回的 hand_edits）要保留：改写会让它们对不上时，工具不写入，先问用户。"),
            spec::<EditSiteFile>("edit_site_file", Scope::Structure, "改一个网站文件里的一处，不用把整个文件重写一遍（草稿，发布后上线）：find 是文件里现有的一段文字，要一字不差；replace 是换成什么。find 必须只对上一处，对上多处时多带一点前后的文字，或者传 all: true 全部替换。改完的文件和 write_site_file 一样检查语法。打包过的大脚本、只改一个地址或一个词的时候用它；check_end 的 near 就是可以拿来当 find 的原文。"),
            spec::<DeleteSiteFile>("delete_site_file", Scope::Structure, "删除一个网站文件：从没发布过的立刻消失，已上线的在发布删除后才消失。"),
            spec::<WrapProject>("wrap_project", Scope::Structure, "把一个现成的项目整个包进一个端（草稿，发布后上线）：zip 里可以是构建好的网站，也可以是整个项目文件夹。它会自己找出要对外提供的那一层（有 dist、build、out 就用它），把写死从 / 开始的地址改到这个端的网址下，把脚本里调用它自己后端的地址（fetch(\"/api/…\") 这种）指到这个端的函数下（/<end>/_fn/api/…，之后在那里写函数来接，不用再动打包好的脚本），把写在页面里的脚本移成文件，带别的框架花括号的页面按原样输出，自己管网址的项目多放一份首页来回答它里面的所有地址；放不进来的文件（源码、服务器端代码、不认识的类型、太大的）不会让整个包失败，而是列在结果里。end 是端的名字（新的端要给 title；留空是网站本身，什么地址都不改）。replace: true 时，这个端里新包没有的旧文件标记为待删除（_fn 下的函数保留）。结果里的 check 就是 check_end 的结果：ok 不是 true 就照 problems 一条条补，再用 check_end 查，直到通过。大包可以把 zip 原样 POST 到 /api/v1/ends/wrap?end=...&title=...&note=...。"),
            spec::<CheckEnd>("check_end", Scope::Read, "适配自检：把一个端（end 留空是网站本身）在草稿里的每个页面、样式和脚本查一遍，说出它现在还不能照原样工作的每一处，每一处带着在哪个文件（file）、是什么（what）、怎么补（fix），脚本里的问题还带着那一处的原文（near）：没有首页、渲染报错、链接和文件指向不存在的地方、页面要调用却没有东西接的后端地址（要写成 _fn 下的函数）、要连别的服务器、脚本和样式来自还没允许的网站、写在页面里不会执行的脚本和事件、浏览器找不到的 import。ok 为 true 才算包好了；unsure 里是分不清的（可能是后端地址，也可能是应用自己的页面地址），不挡 ok，看 near 自己判断。包进来一个项目之后、改完一个端之后都用它。它不开浏览器，运行起来才出的错看不到。"),
            spec::<UploadSiteBundle>("upload_site_bundle", Scope::Structure, "一次上传一个网站文件的 zip（比如 Vite、Next 导出的静态网站，图片和字体一起）作为草稿：每个文件都按 write_site_file 的规则检查，解压后最大 50 MB。有一个文件不合格，整个包都不收，并列出所有问题。replace: true 时，线上有而包里没有的文件会同时标记为待删除；否则保持不变。只有一层顶层文件夹且里面有 index.html 时会去掉这层；目录和 macOS 元数据会跳过。大包也可以把 zip 原样 POST 到 /api/v1/site/bundle?note=...&replace=1。"),
        ]
    })
}

pub fn call(app: &App, actor: &Actor, name: &str, args: Value) -> Result<Value, String> {
    let spec = specs().iter().find(|s| s.name == name).ok_or_else(|| {
        let all: Vec<_> = specs().iter().map(|s| s.name).collect();
        format!("没有名为“{name}”的工具，可用工具：{}。", all.join("、"))
    })?;
    if !actor.can(spec.scope) {
        let need = serde_json::to_value(spec.scope).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
        return Err(format!("“{}”没有权限调用“{name}”：需要 {need} 权限。", actor.name));
    }
    let args = if args.is_null() { json!({}) } else { args };
    // What only reads runs on a reader: the assistant looking through a large collection holds up no write of the
    // site's (an order, a login). The rest takes its turn at the writer.
    if ON_READER.contains(&name) {
        let conn = app.read();
        return dispatch(app, &conn, actor, name, args);
    }
    let conn = app.conn();
    dispatch(app, &conn, actor, name, args)
}

/// Tools that only read, on a reader's connection. (Search on Postgres brings its index up to date first, and the
/// checks and trial runs write and undo: those stay at the writer.)
const ON_READER: [&str; 20] = [
    "list_collections", "get_collection", "get_record", "query_records", "aggregate_records", "list_pending", "list_versions", "list_releases",
    "list_views", "get_site_notes", "get_site_settings", "list_site_files", "get_site_file", "list_members", "list_ends", "list_timers",
    "list_routines", "translation_status", "function_log", "list_services",
];

/// Marker of the fall-through message for a listed tool that has no dispatch arm (checked by a test).
const NOT_IMPLEMENTED: &str = "尚未实现";

fn first_quoted(msg: &str) -> Option<&str> {
    let rest = &msg[msg.find('`')? + 1..];
    Some(&rest[..rest.find('`')?])
}

/// Deserialise a tool's arguments; every failure is a Chinese sentence that names the offending parameter.
fn parse<T: DeserializeOwned>(tool: &str, args: Value) -> Result<T, String> {
    let Value::Object(map) = &args else {
        return Err(format!("“{tool}”的参数必须是一个 JSON 对象，请用 {{\"参数名\": 值}} 的形式传参。"));
    };
    let first = match serde_json::from_value::<T>(args.clone()) {
        Ok(v) => return Ok(v),
        Err(e) => e.to_string(),
    };
    let accepted = || -> String {
        specs()
            .iter()
            .find(|s| s.name == tool)
            .and_then(|s| s.schema["properties"].as_object())
            .map(|p| p.keys().cloned().collect::<Vec<_>>().join("、"))
            .unwrap_or_default()
    };
    if let Some(k) = first_quoted(&first) {
        if first.starts_with("unknown field") && map.contains_key(k) {
            return Err(format!("“{tool}”没有参数“{k}”：可用的参数是 {}。", accepted()));
        }
        let top_level = specs()
            .iter()
            .find(|s| s.name == tool)
            .is_some_and(|s| s.schema["properties"].get(k).is_some());
        if first.starts_with("missing field") && !map.contains_key(k) && top_level {
            return Err(format!("“{tool}”缺少必填参数“{k}”：请补上它。"));
        }
    }
    // Find the top-level parameter whose removal changes the outcome.
    for key in map.keys() {
        let mut copy = map.clone();
        copy.remove(key);
        let same = matches!(serde_json::from_value::<T>(Value::Object(copy)), Err(e) if e.to_string() == first);
        if !same {
            return Err(format!("参数“{key}”不正确，请按工具的参数说明修改（{first}）。"));
        }
    }
    Err(format!("“{tool}”的参数不正确，请按工具的参数说明修改（{first}）。"))
}

fn dispatch(app: &App, conn: &Connection, actor: &Actor, name: &str, args: Value) -> Result<Value, String> {
    match name {
        "list_collections" => parse::<NoArgs>(name, args).and_then(|_| list_collections(conn)),
        "get_collection" => get_collection(conn, parse(name, args)?),
        "create_collection" => create_collection(conn, actor, parse(name, args)?),
        "update_collection" => update_collection(conn, actor, parse(name, args)?),
        "delete_collection" => delete_collection(conn, actor, parse(name, args)?),
        "create_record" => create_record(app, conn, actor, parse(name, args)?),
        "update_record" => update_record(app, conn, actor, parse(name, args)?),
        "delete_record" => delete_record(conn, actor, parse(name, args)?),
        "get_record" => get_record(conn, parse(name, args)?),
        "query_records" => query_records(conn, parse(name, args)?),
        "change_records" => change_records(app, conn, actor, parse(name, args)?),
        "aggregate_records" => aggregate_records(conn, parse(name, args)?),
        "search" => {
            let a: Search = parse(name, args)?;
            let hits = crate::search::search(conn, &a.q, a.collection.as_deref(), crate::access::Viewer::Key, a.limit.unwrap_or(20).clamp(1, 50))?;
            Ok(json!(hits.into_iter().map(|h| json!({ "collection": h.collection, "id": h.id, "snippet": h.snippet })).collect::<Vec<_>>()))
        }
        "schedule_publish" => {
            let a: SchedulePublish = parse(name, args)?;
            let note = check_note(&a.note)?;
            let at = crate::schedule::normalize(conn, &a.at, a.tz_offset_minutes.unwrap_or(0))?;
            let id = crate::schedule::create(conn, actor, &at, a.targets, note)?;
            Ok(json!({ "id": id, "at_utc": at }))
        }
        "list_schedules" => parse::<NoArgs>(name, args).and_then(|_| Ok(json!(crate::schedule::list(conn)?))),
        "cancel_schedule" => {
            let a: IdArgs = parse(name, args)?;
            crate::schedule::cancel(conn, a.id).map(|_| json!({ "id": a.id, "status": "cancelled" }))
        }
        "set_translation" => set_translation(conn, actor, &app.origin, parse(name, args)?),
        "translation_status" => translation_status(conn, parse(name, args)?),
        "list_pending" => parse::<NoArgs>(name, args).and_then(|_| pending_view(conn)),
        "publish" => publish(conn, actor, parse(name, args)?),
        "list_versions" => list_versions(conn, parse(name, args)?),
        "restore_version" => restore_version(conn, actor, parse(name, args)?),
        "discard_draft" => {
            let a: DiscardDraft = parse(name, args)?;
            // The note is for whoever reads the session; a dropped draft leaves no history to keep it in.
            drop(a.note);
            let all: Vec<String> = a.target.into_iter().chain(a.targets.unwrap_or_default()).collect();
            if all.is_empty() {
                return Err("target 或 targets 给一个：要放弃哪一样（或哪几样）的草稿。".into());
            }
            let mut out = vec![];
            for target in all {
                out.push(discard_draft(conn, actor, TargetArgs { target })?);
            }
            Ok(if out.len() == 1 { out.remove(0) } else { json!({ "discarded": out.len(), "each": out }) })
        }
        "list_releases" => {
            let a: ListReleases = parse(name, args)?;
            changes::releases(conn, a.limit.unwrap_or(20), a.all.unwrap_or(false))
        }
        "undo_release" => undo_release(conn, actor, parse(name, args)?),
        "list_views" => parse::<NoArgs>(name, args).and_then(|_| list_views(conn)),
        "set_view" => set_view(conn, actor, parse(name, args)?),
        "delete_view" => delete_view(conn, actor, parse(name, args)?),
        "get_site_notes" => parse::<NoArgs>(name, args).and_then(|_| get_site_notes(conn)),
        "set_site_notes" => set_site_notes(conn, actor, parse(name, args)?),
        "set_member_login" => {
            let a: SetMemberLogin = parse(name, args)?;
            crate::members::set_login(conn, actor, a.enabled, check_note(&a.note)?)
        }
        "check_page" => {
            let a: CheckPage = parse(name, args)?;
            crate::check::page(app, conn, &a.path, a.member.as_ref())
        }
        "run_function" => crate::func::trial(conn, &app.data_dir.join("uploads"), parse(name, args)?),
        "function_log" => {
            let a: FunctionLog = parse(name, args)?;
            crate::func::log(conn, a.path.as_deref(), a.limit.unwrap_or(20))
        }
        "list_ends" => parse::<NoArgs>(name, args).and_then(|_| crate::ends::list(conn, &app.name(conn, true), &|n| crate::ends::url(app, conn, n))),
        "set_end" => {
            let a: SetEnd = parse(name, args)?;
            crate::ends::set(conn, actor, &a.name, a.title, a.enter, check_note(&a.note)?)
        }
        "delete_end" => {
            let a: DeleteEnd = parse(name, args)?;
            crate::ends::delete(conn, actor, &a.name, check_note(&a.note)?)
        }
        "list_timers" => parse::<NoArgs>(name, args).and_then(|_| crate::timers::list(conn)),
        "list_services" => parse::<NoArgs>(name, args).map(|_| json!(crate::services::list(conn))),
        "set_timer" => {
            let a: SetTimer = parse(name, args)?;
            let timer = crate::timers::Timer { name: a.name, path: a.path, every_minutes: a.every_minutes, at: a.at, tz_offset_minutes: a.tz_offset_minutes.unwrap_or(0) };
            crate::timers::set(conn, actor, timer, check_note(&a.note)?)
        }
        "set_routine" => {
            let a: SetRoutine = parse(name, args)?;
            let note = check_note(&a.note)?;
            let r = crate::routines::Routine {
                name: a.name,
                instruction: a.instruction,
                every_minutes: a.every_minutes,
                at: a.at,
                tz_offset_minutes: a.tz_offset_minutes.unwrap_or(0),
                weekday: a.weekday,
                publish: a.publish.unwrap_or_else(|| "ask".into()),
                approval: a.approval,
                by: String::new(),
            };
            crate::routines::set(conn, actor, r, note)
        }
        "list_routines" => parse::<NoArgs>(name, args).and_then(|_| crate::routines::list(conn)),
        "delete_routine" => {
            let a: DeleteRoutine = parse(name, args)?;
            let note = check_note(&a.note)?;
            crate::routines::delete(conn, actor, &a.name, note)
        }
        "delete_timer" => {
            let a: DeleteTimer = parse(name, args)?;
            crate::timers::delete(conn, actor, &a.name, check_note(&a.note)?)
        }
        "list_members" => {
            let a: ListMembers = parse(name, args)?;
            crate::members::list(conn, a.status.as_deref(), a.query.as_deref(), a.limit.unwrap_or(50), a.offset.unwrap_or(0))
        }
        "set_member_data" => {
            let a: SetMemberData = parse(name, args)?;
            check_note(&a.note)?;
            crate::members::set_data(conn, a.id, &a.data)
        }
        "set_member_status" => {
            let a: SetMemberStatus = parse(name, args)?;
            check_note(&a.note)?;
            crate::members::set_status(conn, a.id, &a.status)
        }
        "get_site_settings" => parse::<NoArgs>(name, args).and_then(|_| get_site_settings(conn)),
        "set_site_settings" => set_site_settings(conn, actor, parse(name, args)?),
        "upload_media" => upload_media(app, parse(name, args)?),
        "list_site_files" => parse::<NoArgs>(name, args).and_then(|_| list_site_files(conn)),
        "get_site_file" => get_site_file(conn, parse(name, args)?),
        "write_site_file" => write_site_file(conn, actor, parse(name, args)?),
        "edit_site_file" => edit_site_file(conn, actor, parse(name, args)?),
        "delete_site_file" => delete_site_file(conn, actor, parse(name, args)?),
        "upload_site_bundle" => upload_site_bundle(conn, actor, parse(name, args)?),
        "wrap_project" => wrap_project(app, conn, actor, parse(name, args)?),
        "check_end" => {
            let a: CheckEnd = parse(name, args)?;
            crate::wrap::check(app, conn, a.end.trim())
        }
        _ => Err(format!("工具“{name}”{NOT_IMPLEMENTED}：它出现在工具列表里却没有处理逻辑，请联系开发者。")),
    }
}

/// Distinguishes a key that is present with `null` (`Some(None)`) from one that is absent (`None`).
fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<Value>>, D::Error> {
    Ok(Some(Option::deserialize(d)?))
}

fn check_note(note: &str) -> Result<&str, String> {
    let note = note.trim();
    if note.is_empty() {
        return Err("note 不能为空：请用一句话写明这次修改的原因。".into());
    }
    if note.chars().count() > 200 {
        return Err("note 太长：最多 200 个字符，请缩短。".into());
    }
    Ok(note)
}

// ---- collection tools ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NameArgs {
    name: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CreateCollection {
    name: String,
    title: String,
    #[serde(default)]
    single: bool,
    /// Old form of `read: public`.
    #[serde(default)]
    public_read: bool,
    /// Who may read live records: public, members (logged-in members), owner (each member their own), private
    /// (default), or a condition that is asked of every record and filters every list, such as
    /// "record.open == true or record.owner == member.id or member.kind == 'teacher'". A collection read by a
    /// condition has no record pages and is left out of search for every visitor and member, whatever the
    /// condition would let them see: only an API key (and this `search` tool) finds its records.
    read: Option<String>,
    /// Who may add records from the site, live at once: none (default), members, public, or a condition on the
    /// member and what is sent, such as "member.kind == 'student' and data.class == member.class" (data.<field>;
    /// there is no record yet).
    create: Option<String>,
    /// Who may change a live record from the site (PATCH /api/v1/content/<name>/<id>), live at once: none (default),
    /// owner (the member who added it), members, or a condition such as
    /// "record.owner == member.id and data.status == record.status". In a condition: record.<field>, record.id,
    /// record.owner; member (logged in), member.id, member.email, member.name; data.<field> (what the record would
    /// become); numbers, 'text', true, false, null; == != < <= > >=; and, or, not; brackets. A condition may look
    /// past the record: exists(memberships, it.member == member.id and it.org == record.org) is true when a live
    /// record of another collection (it) meets the inner condition (index the fields it compares); record.article.dept
    /// follows a single relation field to the record it points at (data. and it. too); now and today are the time
    /// and the date in UTC, to compare with a date field; record.status in ['open', 'pending']. These work in read,
    /// create, update, delete and in the door of a surface (set_end's enter).
    update: Option<String>,
    /// Who may remove a live record from the site (DELETE /api/v1/content/<name>/<id>): the same rules as `update`.
    delete: Option<String>,
    /// Where each record's page lives, like "/news/{slug}"; "/<name>/{slug}" when left out. Pages appear once the
    /// site has a detail template: "<name>/_item.html" or the site-wide "_item.html".
    url: Option<String>,
    /// In the site's other languages: "fallback" (default) or "hide" records without a translation.
    untranslated: Option<crate::schema::Untranslated>,
    /// The admin nav's group, named after the site's section (租赁业务 holds 设备租赁 and 琴房租赁).
    group: Option<String>,
    /// Order in the admin nav, lowest first: follow the site's own navigation.
    position: Option<i64>,
    /// Indexes over two or three fields together, in order, for lists of many records that compare the first
    /// for equality and filter or sort by the next: [["org", "status"], ["org", "due"]] serves "org = 3 and status
    /// = open" and "org = 3, newest due first". At most 5; single-value text, number, boolean, date, select and
    /// relation fields. A field in one may be filtered and sorted on without an index of its own.
    indexes: Option<Vec<Vec<String>>>,
    /// false: its records keep no versions (nothing of theirs to restore), for a great many records nobody goes
    /// back to, such as readings or logs: each is then stored once instead of twice.
    history: Option<bool>,
    /// false: its records are left out of the full-text index, and `search` never finds them. With history: false,
    /// a collection of readings or logs is stored once instead of three times.
    search: Option<bool>,
    fields: Vec<FieldDef>,
    note: String,
}

/// Only the properties that appear are changed; `name` cannot be changed.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FieldChange {
    name: String,
    title: Option<String>,
    #[serde(rename = "type")]
    kind: Option<FieldType>,
    required: Option<bool>,
    unique: Option<bool>,
    index: Option<bool>,
    multiple: Option<bool>,
    /// A value sets the default; `null` removes it.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Option<Value>")]
    default: Option<Option<Value>>,
    options: Option<Vec<String>>,
    target: Option<String>,
    /// false keeps a text field the same in every language (codes, names of things).
    translate: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct UpdateCollection {
    name: String,
    title: Option<String>,
    /// Old form of `read`: true means public, false private.
    public_read: Option<bool>,
    /// public, members, owner, private, or a condition (see create_collection).
    read: Option<String>,
    /// none, members, public, or a condition (see create_collection).
    create: Option<String>,
    /// Who may change a live record from the site: none, owner, members, or a condition (see create_collection).
    update: Option<String>,
    /// Who may remove a live record from the site: none, owner, members, or a condition.
    delete: Option<String>,
    /// Where each record's page lives, like "/news/{slug}" or "/products/{category.slug}/{slug}"; "" for the default.
    url: Option<String>,
    /// In the site's other languages: "fallback" shows untranslated records in the default language, "hide" leaves them out.
    untranslated: Option<crate::schema::Untranslated>,
    /// The admin nav's group; "" takes it out of its group.
    group: Option<String>,
    /// Order in the admin nav, lowest first.
    position: Option<i64>,
    /// The collection's indexes over several fields, all of them (see create_collection); [] removes them.
    indexes: Option<Vec<Vec<String>>>,
    /// false: no versions from now on (see create_collection); true: kept again.
    history: Option<bool>,
    /// false: out of the full-text index (what it had there goes once this is published); true: back in.
    search: Option<bool>,
    add_fields: Option<Vec<FieldDef>>,
    change_fields: Option<Vec<FieldChange>>,
    remove_fields: Option<Vec<String>>,
    /// Required when `remove_fields` would drop values: the number of records that hold them.
    confirm: Option<i64>,
    note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeleteCollection {
    name: String,
    /// Required when the collection holds records: how many.
    confirm: Option<i64>,
    note: String,
}

/// (name, definition, status) of every collection that is not deleted.
fn collections(conn: &Connection, only: Option<&str>) -> Result<Vec<(String, CollectionDef, &'static str)>, String> {
    let names: Vec<String> = match only {
        Some(n) => vec![n.to_string()],
        None => {
            let mut stmt = conn
                .prepare("SELECT name FROM collections WHERE deleted = 0 OR draft IS NOT NULL ORDER BY name")
                .map_err(|e| format!("读取集合失败：{e}"))?;
            let rows = stmt.query_map([], |r| r.get(0)).map_err(|e| format!("读取集合失败：{e}"))?;
            rows.collect::<Result<_, _>>().map_err(|e| format!("读取集合失败：{e}"))?
        }
    };
    let mut out = vec![];
    for name in names {
        if let Some((def, st)) = changes::collection_view(conn, &name)? {
            out.push((name, def, st));
        }
    }
    Ok(out)
}

fn list_collections(conn: &Connection) -> Result<Value, String> {
    let mut out = vec![];
    for (name, def, status) in collections(conn, None)? {
        out.push(json!({ "name": def.name, "title": def.title, "single": def.single, "status": status,
            "record_count": changes::record_count(conn, &name)? }));
    }
    Ok(Value::Array(out))
}

fn get_collection(conn: &Connection, a: NameArgs) -> Result<Value, String> {
    let (name, def, status) = collections(conn, Some(&a.name))?
        .pop()
        .ok_or_else(|| format!("集合“{}”不存在或已删除，请先用 list_collections 查看现有集合。", a.name))?;
    Ok(json!({ "definition": def, "status": status, "record_count": changes::record_count(conn, &name)? }))
}

/// Every relation target must be an existing, non-deleted collection, or the collection itself.
fn check_targets(conn: &Connection, def: &CollectionDef) -> Result<(), String> {
    for f in def.fields.iter().filter(|f| f.kind == FieldType::Relation) {
        let t = f.target.as_deref().unwrap_or_default();
        let exists = t == def.name
            || conn
                .query_row("SELECT 1 FROM collections WHERE name = ?1 AND deleted = 0", [t], |_| Ok(()))
                .optional()
                .map_err(|e| format!("检查目标集合“{t}”失败：{e}"))?
                .is_some();
        if !exists {
            return Err(format!("关联字段“{}”的目标集合“{t}”不存在：请先创建它，或改成已有集合的名字。", f.name));
        }
    }
    Ok(())
}

fn save_collection(conn: &Connection, actor: &Actor, def: &CollectionDef, note: &str) -> Result<Value, String> {
    crate::schema::check_def_in(conn, def)?;
    check_targets(conn, def)?;
    changes::save_definition(conn, actor, def, note)?;
    Ok(json!({ "name": def.name, "status": changes::collection_status(conn, &def.name)? }))
}

fn create_collection(conn: &Connection, actor: &Actor, a: CreateCollection) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let def = CollectionDef {
        name: a.name,
        title: a.title,
        single: a.single,
        access: {
            let mut access = crate::schema::Access { update: crate::schema::kept_rule(a.update), delete: crate::schema::kept_rule(a.delete), ..Default::default() };
            access.set_read(a.read.as_deref().unwrap_or(if a.public_read { "public" } else { "private" }));
            access.set_create(a.create.as_deref().unwrap_or("none"));
            access
        },
        fields: a.fields,
        url: a.url.filter(|u| !u.trim().is_empty()),
        untranslated: a.untranslated,
        group: a.group.map(|g| g.trim().to_string()).filter(|g| !g.is_empty()),
        position: a.position,
        indexes: a.indexes.unwrap_or_default(),
        // Only the exception is written down: a definition that says nothing keeps history and is searched.
        history: a.history.filter(|keep| !keep),
        search: a.search.filter(|searched| !searched),
    };
    let taken = conn
        .query_row("SELECT 1 FROM collections WHERE name = ?1", [&def.name], |_| Ok(()))
        .optional()
        .map_err(|e| format!("检查集合名“{}”失败：{e}", def.name))?;
    if taken.is_some() {
        if changes::collection_status(conn, &def.name)? == "deleted" {
            return Err(format!(
                "名字“{0}”属于一个已删除的集合，它的记录还保留着：要用回它，请对 collection:{0} 调用 list_versions 和 restore_version 把它恢复；否则换一个名字。",
                def.name
            ));
        }
        let pending = if changes::collection_status(conn, &def.name)? == "deleting" {
            format!("它正等待删除；对 collection:{} 调用 discard_draft 可以取消删除。", def.name)
        } else {
            "要修改它请用 update_collection。".to_string()
        };
        return Err(format!("集合“{}”已存在，请换一个名字。{pending}", def.name));
    }
    save_collection(conn, actor, &def, note)
}

fn update_collection(conn: &Connection, actor: &Actor, a: UpdateCollection) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let mut def = changes::effective_def(conn, &a.name)?;
    if let Some(t) = a.title {
        def.title = t;
    }
    if let Some(p) = a.public_read {
        def.access.set_read(if p { "public" } else { "private" });
    }
    if let Some(r) = &a.read {
        def.access.set_read(r);
    }
    if let Some(c) = &a.create {
        def.access.set_create(c);
    }
    if a.update.is_some() {
        def.access.update = crate::schema::kept_rule(a.update);
    }
    if a.delete.is_some() {
        def.access.delete = crate::schema::kept_rule(a.delete);
    }
    if let Some(u) = a.url {
        def.url = Some(u.trim().to_string()).filter(|u| !u.is_empty());
    }
    if let Some(u) = a.untranslated {
        def.untranslated = Some(u);
    }
    if let Some(g) = a.group {
        def.group = Some(g.trim().to_string()).filter(|g| !g.is_empty());
    }
    if let Some(indexes) = a.indexes {
        def.indexes = indexes;
    }
    if let Some(keep) = a.history {
        def.history = (!keep).then_some(false);
    }
    if let Some(searched) = a.search {
        def.search = (!searched).then_some(false);
    }
    if let Some(p) = a.position {
        def.position = Some(p);
    }
    for f in a.add_fields.unwrap_or_default() {
        if def.field(&f.name).is_some() {
            return Err(format!("字段“{}”已存在：不能重复添加，要修改请用 change_fields。", f.name));
        }
        def.fields.push(f);
    }
    for c in a.change_fields.unwrap_or_default() {
        let f = def
            .fields
            .iter_mut()
            .find(|f| f.name == c.name)
            .ok_or_else(|| format!("字段“{}”不存在：无法修改，请检查字段名。", c.name))?;
        if let Some(v) = c.title { f.title = v }
        if let Some(v) = c.kind { f.kind = v }
        if let Some(v) = c.required { f.required = v }
        if let Some(v) = c.unique { f.unique = v }
        if let Some(v) = c.index { f.index = v }
        if let Some(v) = c.multiple { f.multiple = v }
        if let Some(v) = c.default { f.default = v }
        if let Some(v) = c.options { f.options = v }
        if let Some(v) = c.target { f.target = Some(v) }
        if let Some(v) = c.translate { f.translate = Some(v) }
    }
    let removed = a.remove_fields.unwrap_or_default();
    for n in &removed {
        let i = def
            .fields
            .iter()
            .position(|f| &f.name == n)
            .ok_or_else(|| format!("字段“{n}”不存在：无法删除，请检查字段名。"))?;
        def.fields.remove(i);
    }
    // An index over a field that goes goes with it.
    def.indexes.retain(|fields| !fields.iter().any(|f| removed.contains(f)));
    let affected = changes::affected_by_removal(conn, &a.name, &removed)?;
    if affected > 0 && a.confirm != Some(affected) {
        return Err(format!(
            "删除字段 {} 会让 {affected} 条记录里已有的内容不再显示：确认要删，请加上参数 confirm: {affected}。内容不会被清除，把字段加回来就能恢复。",
            removed.join("、")
        ));
    }
    save_collection(conn, actor, &def, note)
}

fn delete_collection(conn: &Connection, actor: &Actor, a: DeleteCollection) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    changes::effective_def(conn, &a.name)?;
    let count = changes::record_count(conn, &a.name)?;
    if count > 0 && a.confirm != Some(count) {
        let fate = if changes::collection_status(conn, &a.name)? == "draft" {
            "这个集合从未发布，它和这些记录会被直接清除、无法恢复"
        } else {
            "发布删除后记录会保留，恢复集合就能找回"
        };
        return Err(format!("集合“{}”里有 {count} 条记录（{fate}）：确认要删除，请加上参数 confirm: {count}。", a.name));
    }
    changes::mark_deleted(conn, actor, &Target::Collection(a.name.clone()), note)?;
    // A never-published collection's row is gone, so its status is "deleted".
    let status = changes::collection_status(conn, &a.name)?;
    Ok(json!({ "name": a.name, "status": status }))
}

// ---- record tools ----

/// The most records one `change_records` takes: every one that matches, or none.
const MAX_BATCH: usize = 10_000;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CreateRecord {
    collection: String,
    data: Value,
    /// The record's address segment; made from its title when left out.
    slug: Option<String>,
    note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct UpdateRecord {
    id: i64,
    data: Value,
    /// A new address segment (a draft until published; the old address keeps redirecting).
    slug: Option<String>,
    note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeleteRecord {
    id: i64,
    note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GetRecord {
    id: i64,
    /// true: the live copy, as visitors see it now, instead of the draft.
    live: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct QueryRecords {
    collection: String,
    /// `{"field": value}` or `{"field": {"gte": value}}`, on any field; operators: eq ne gt gte lt lte contains, in (one
    /// of a list) and null (true: not filled in, blank text included; false: filled in). On a field of many values
    /// (multiple): eq has the value, ne has not, in has any of them, null has none.
    filter: Option<Value>,
    /// Keep only records in these states (draft, changed, deleting, published); leave out for all.
    status: Option<Vec<query::Status>>,
    /// Field name, or `-field` for descending. Default: newest first.
    sort: Option<String>,
    /// 1 to 100, default 20.
    limit: Option<i64>,
    offset: Option<i64>,
    /// Text to look for anywhere in a record, in any field; drafts are searched too.
    search: Option<String>,
    /// Only the records this member added from the site.
    owner: Option<i64>,
    /// true: the live copies, as visitors see them now, instead of the drafts (status is then left out).
    live: Option<bool>,
    /// false: no count of all that match, only whether more come after this page (`more`): much faster on a large
    /// collection.
    total: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ChangeRecords {
    collection: String,
    /// Which records, as in query_records; leave out (with the others) for every record of the collection.
    filter: Option<Value>,
    /// Keep only records in these states (draft, changed, published).
    status: Option<Vec<query::Status>>,
    /// Text anywhere in a record.
    search: Option<String>,
    /// Only the records this member added from the site.
    owner: Option<i64>,
    /// Only these records.
    ids: Option<Vec<i64>>,
    /// Which come first (a field, `-field` for descending; default the oldest first, by id), for `limit`.
    sort: Option<String>,
    /// Only the first this many that match, in `sort`'s order ("the oldest 2000"): no more than 10000.
    limit: Option<usize>,
    /// The same values for every record: `{"status": "shipped"}`; null empties a field.
    set: Option<Value>,
    /// JavaScript: a function from one record (its fields and `id`) to the fields to change in it, or null to
    /// leave it as it is: `r => ({ price: Math.round(r.price * 90) / 100 })`. It can only compute.
    script: Option<String>,
    /// true: mark every record chosen for deletion.
    delete: Option<bool>,
    /// A member's id: the records chosen become theirs, as if they had added them (who sees them under an `owner`
    /// rule, whose they are in a function), once published like any change.
    owner_to: Option<i64>,
    note: String,
}

struct RecRow {
    collection: String,
    published: Option<String>,
    draft: Option<String>,
    draft_deleted: bool,
}

impl RecRow {
    fn status(&self) -> &'static str {
        changes::status(self.published.is_some(), self.draft.is_some(), self.draft_deleted)
    }
}

fn find_record(conn: &Connection, id: i64) -> Result<Option<RecRow>, String> {
    conn.query_row("SELECT collection, published, draft, draft_deleted FROM records WHERE id = ?1", [id], |r| {
        Ok(RecRow { collection: r.get(0)?, published: r.get(1)?, draft: r.get(2)?, draft_deleted: r.get(3)? })
    })
    .optional()
    .map(|r| r.filter(|r| r.published.is_some() || r.draft.is_some()))
    .map_err(|e| format!("读取记录 {id} 失败：{e}"))
}

fn load_record(conn: &Connection, id: i64) -> Result<RecRow, String> {
    find_record(conn, id)?.ok_or_else(|| format!("记录 {id} 不存在或已被删除：请检查编号。"))
}

/// Every relation value in `changed` must be a live record of the field's target collection.
fn check_relations(conn: &Connection, def: &CollectionDef, changed: &Value) -> Result<(), String> {
    for f in def.fields.iter().filter(|f| f.kind == FieldType::Relation) {
        let ids = match changed.get(&f.name) {
            Some(Value::Array(a)) => a.clone(),
            Some(Value::Null) | None => continue,
            Some(v) => vec![v.clone()],
        };
        let target = f.target.as_deref().unwrap_or_default();
        for id in ids.iter().filter_map(Value::as_i64) {
            let found = find_record(conn, id)?.filter(|r| r.collection == target);
            if found.is_none() {
                return Err(format!("关联字段“{}”指向的记录 {id} 不存在：它必须是集合“{target}”里现有的记录，请检查编号。", f.name));
            }
        }
    }
    Ok(())
}

/// Links in rich text that point at a record's page on this site are kept as `/_r/<id>`, so they follow the record.
fn own_links(conn: &Connection, origin: &str, def: &CollectionDef, mut doc: Value) -> Value {
    for f in def.fields.iter().filter(|f| f.kind == crate::schema::FieldType::Richtext) {
        if let Some(Value::String(html)) = doc.get_mut(&f.name) {
            *html = crate::routes::link_refs(conn, origin, html);
        }
    }
    doc
}

/// Whether another record of the collection already uses `slug` in `lang`.
fn lang_slug_taken(conn: &Connection, collection: &str, id: i64, lang: &str, slug: &str) -> Result<bool, String> {
    conn.query_row(
        &format!("SELECT EXISTS(SELECT 1 FROM records WHERE collection = ?1 AND id != ?2 AND json_extract(coalesce(draft, published), '$._i18n.\"{lang}\"._slug') = ?3)"),
        crate::db::params![collection, id, slug],
        |r| r.get(0),
    )
    .map_err(|e| format!("检查网址名失败：{e}"))
}

fn set_translation(conn: &Connection, actor: &Actor, origin: &str, a: SetTranslation) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let langs = crate::langs::load(conn, true).ok_or("网站还没有设置多种语言：先用 set_site_settings 设 languages。")?;
    if langs.get(&a.lang).is_none() || langs.is_default(&a.lang) {
        let others: Vec<&str> = langs.list.iter().skip(1).map(|l| l.code.as_str()).collect();
        return Err(format!("“{}”不是要翻译的语言：可以翻译成 {}。默认语言的文字直接用 update_record 改。", a.lang, others.join("、")));
    }
    let row = load_record(conn, a.id)?;
    if row.status() == "deleting" {
        return Err(format!("记录 {} 正等待删除，不能修改：如要保留它，请先用 discard_draft 放弃删除。", a.id));
    }
    let def = changes::effective_def(conn, &row.collection)?;
    let mut doc: Value = match (&row.draft, &row.published) {
        (Some(d), _) => serde_json::from_str(d).map_err(|e| format!("记录 {} 的内容已损坏：{e}", a.id))?,
        (None, Some(p)) => changes::to_current(conn, &row.collection, &serde_json::from_str(p).map_err(|e| format!("记录 {} 的内容已损坏：{e}", a.id))?)?,
        (None, None) => json!({}),
    };
    let mut t = doc[crate::langs::KEY][&a.lang].as_object().cloned().unwrap_or_default();
    let mut src = t.get("_src").and_then(Value::as_object).cloned().unwrap_or_default();
    let data = match &a.data {
        Value::Null => serde_json::Map::new(),
        Value::Object(o) => o.clone(),
        _ => return Err("data 要是一个对象，比如 {\"title\": \"...\"}。".into()),
    };
    for (k, v) in data {
        let f = def.field(&k).ok_or_else(|| format!("集合“{}”没有字段“{k}”：请检查字段名。", def.name))?;
        if !crate::langs::translated(f) {
            return Err(format!("字段“{k}”不翻译（只有文字和富文本字段会翻译，或者它设了 translate: false），各语言共用一个值，直接用 update_record 改。"));
        }
        if v.is_null() || v.as_str().is_some_and(|s| s.trim().is_empty()) {
            t.remove(&k);
            src.remove(&k);
            continue;
        }
        let mut v = crate::schema::check_value(f, &v).map_err(|e| format!("字段“{k}”的值 {v} 不合法：{e}"))?;
        if let (FieldType::Richtext, Value::String(html)) = (&f.kind, &v) {
            v = Value::String(crate::routes::link_refs(conn, origin, html));
        }
        t.insert(k.clone(), v);
        src.insert(k.clone(), json!(crate::langs::fingerprint(doc.get(&k).unwrap_or(&Value::Null))));
    }
    if let Some(h) = a.hide {
        if h { t.insert("_hide".into(), json!(true)); } else { t.remove("_hide"); }
    }
    let wanted = match a.slug.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => {
            crate::routes::check_slug(s)?;
            if lang_slug_taken(conn, &row.collection, a.id, &a.lang, s)? {
                return Err(format!("网址名“{s}”在 {} 里已经被别的记录用了，请换一个。", a.lang));
            }
            Some(s.to_string())
        }
        // First translation of the title: an address made from it.
        None if t.get("_slug").is_none() => {
            let title = def.fields.iter().filter(|f| f.kind == FieldType::Text && !f.multiple).find_map(|f| t.get(&f.name).and_then(Value::as_str)).unwrap_or_default();
            let base = crate::routes::slugify(title);
            if base.is_empty() {
                None
            } else {
                let mut s = base.clone();
                let mut n = 2;
                while lang_slug_taken(conn, &row.collection, a.id, &a.lang, &s)? {
                    s = format!("{base}-{n}");
                    n += 1;
                }
                Some(s)
            }
        }
        None => None,
    };
    if let Some(s) = wanted {
        t.insert("_slug".into(), json!(s));
    }
    t.insert("_src".into(), Value::Object(src));
    if !doc.is_object() {
        doc = json!({});
    }
    if !doc[crate::langs::KEY].is_object() {
        doc[crate::langs::KEY] = json!({});
    }
    doc[crate::langs::KEY][&a.lang] = Value::Object(t);
    changes::save_draft(conn, actor, &Target::Record(a.id), &doc, note)?;
    Ok(json!({ "id": a.id, "lang": a.lang, "status": crate::langs::status(&def, &doc, &a.lang), "slug": doc[crate::langs::KEY][&a.lang]["_slug"] }))
}

fn translation_status(conn: &Connection, a: TranslationStatus) -> Result<Value, String> {
    let langs = crate::langs::load(conn, true).ok_or("网站还没有设置多种语言。")?;
    let codes: Vec<String> = match &a.lang {
        Some(l) if langs.get(l).is_some() && !langs.is_default(l) => vec![l.clone()],
        Some(l) => return Err(format!("“{l}”不是网站要翻译的语言。")),
        None => langs.list.iter().skip(1).map(|l| l.code.clone()).collect(),
    };
    let names: Vec<String> = match &a.collection {
        Some(c) => vec![c.clone()],
        None => conn
            .prepare("SELECT name FROM collections WHERE deleted = 0 ORDER BY name")
            .and_then(|mut s| s.query_map([], |r| r.get(0))?.collect())
            .map_err(|e| format!("读取集合失败：{e}"))?,
    };
    let mut out = vec![];
    for name in names {
        let Ok(def) = changes::effective_def(conn, &name) else { continue };
        if !def.fields.iter().any(crate::langs::translated) {
            continue;
        }
        let rows: Vec<(i64, String)> = conn
            .prepare("SELECT id, coalesce(draft, published) FROM records WHERE collection = ?1 AND draft_deleted = 0 AND coalesce(draft, published) IS NOT NULL ORDER BY id")
            .and_then(|mut s| s.query_map([&name], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
            .map_err(|e| format!("读取记录失败：{e}"))?;
        for code in &codes {
            let (mut missing, mut stale, mut done) = (vec![], vec![], 0);
            for (id, doc) in &rows {
                let doc: Value = serde_json::from_str(doc).unwrap_or(Value::Null);
                if doc[crate::langs::KEY][code]["_hide"].as_bool() == Some(true) {
                    continue;
                }
                match crate::langs::summary(&def, &doc, code) {
                    Some("missing") => missing.push(*id),
                    Some("stale") => stale.push(*id),
                    Some(_) => done += 1,
                    None => {}
                }
            }
            out.push(json!({ "collection": name, "lang": code, "done": done, "missing": missing.len(), "stale": stale.len(),
                "missing_ids": missing.iter().take(50).collect::<Vec<_>>(), "stale_ids": stale.iter().take(50).collect::<Vec<_>>() }));
        }
    }
    Ok(json!(out))
}

fn create_record(app: &App, conn: &Connection, actor: &Actor, a: CreateRecord) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let def = changes::effective_def(conn, &a.collection)?;
    if def.single && changes::record_count(conn, &a.collection)? > 0 {
        return Err(format!("集合“{}”是单例集合，已经有一条记录：请用 update_record 修改它。", a.collection));
    }
    let doc = crate::schema::fill_defaults(&def, normalize(&def, &json!({}), &a.data)?)?;
    crate::media::check_fields(&app.data_dir.join("uploads"), &def, &a.data)?;
    changes::check_unique(conn, &def, None, &doc, false)?;
    check_relations(conn, &def, &doc)?;
    let doc = own_links(conn, &app.origin, &def, doc);
    let id = changes::insert_record(conn, actor, &a.collection, &doc, note)?;
    let slug = match a.slug.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => crate::routes::rename(conn, &a.collection, id, s).map(|_| s.to_string())?,
        None => crate::routes::assign(conn, &def, id, &doc)?,
    };
    Ok(json!({ "id": id, "slug": slug, "status": load_record(conn, id)?.status() }))
}

fn update_record(app: &App, conn: &Connection, actor: &Actor, a: UpdateRecord) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let row = load_record(conn, a.id)?;
    if row.status() == "deleting" {
        return Err(format!("记录 {} 正等待删除，不能修改：如要保留它，请先用 discard_draft 放弃删除。", a.id));
    }
    let def = changes::effective_def(conn, &row.collection)?;
    let base: Value = match (&row.draft, &row.published) {
        (Some(d), _) => serde_json::from_str(d).map_err(|e| format!("记录 {} 的内容已损坏：{e}", a.id))?,
        (None, Some(p)) => {
            // Only a live copy: it follows the live definition, drafts follow the one in force for drafts.
            let live: Value = serde_json::from_str(p).map_err(|e| format!("记录 {} 的内容已损坏：{e}", a.id))?;
            changes::to_current(conn, &row.collection, &live)?
        }
        (None, None) => json!({}),
    };
    let doc = own_links(conn, &app.origin, &def, normalize(&def, &base, &a.data)?);
    crate::media::check_fields(&app.data_dir.join("uploads"), &def, &a.data)?;
    changes::check_unique(conn, &def, Some(a.id), &doc, false)?;
    check_relations(conn, &def, &a.data)?;
    changes::save_draft(conn, actor, &Target::Record(a.id), &doc, note)?;
    if let Some(s) = a.slug.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        crate::routes::rename(conn, &row.collection, a.id, s)?;
    }
    Ok(json!({ "id": a.id, "status": load_record(conn, a.id)?.status() }))
}

fn delete_record(conn: &Connection, actor: &Actor, a: DeleteRecord) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    load_record(conn, a.id)?;
    changes::mark_deleted(conn, actor, &Target::Record(a.id), note)?;
    let status = find_record(conn, a.id)?.map_or("deleted", |r| r.status());
    Ok(json!({ "id": a.id, "status": status }))
}

fn collection_def_for_read(conn: &Connection, name: &str) -> Result<CollectionDef, String> {
    changes::collection_view(conn, name)?
        .map(|(d, _)| d)
        .ok_or_else(|| format!("集合“{name}”不存在或已删除，请先用 list_collections 查看现有集合。"))
}

fn get_record(conn: &Connection, a: GetRecord) -> Result<Value, String> {
    let row = load_record(conn, a.id)?;
    let def = collection_def_for_read(conn, &row.collection)?;
    let text = match a.live {
        Some(true) => row.published.as_deref().ok_or_else(|| format!("记录 {} 还没有上线：它只有草稿。", a.id))?,
        _ => row.draft.as_deref().or(row.published.as_deref()).unwrap_or("{}"),
    };
    let doc: Value = serde_json::from_str(text).map_err(|e| format!("记录 {} 的内容已损坏：{e}", a.id))?;
    let slug: Option<String> = conn.query_row("SELECT coalesce(draft_slug, slug) FROM records WHERE id = ?1", [a.id], |r| r.get(0)).ok().flatten();
    let url = crate::routes::url_for(conn, crate::site::Mode::Preview, &def, a.id, &doc);
    Ok(json!({ "id": a.id, "collection": row.collection, "status": row.status(), "slug": slug, "url": url, "data": project(&def, &doc) }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AggregateRecords {
    collection: String,
    /// As in query_records.
    filter: Option<Value>,
    /// Keep only records in these states (draft, changed, deleting, published); leave out for all.
    status: Option<Vec<query::Status>>,
    /// Text to look for anywhere in a record.
    search: Option<String>,
    /// One line per value of this field instead of one line in all.
    group_by: Option<String>,
    /// Number fields to add up.
    #[serde(default)]
    sum: Vec<String>,
    #[serde(default)]
    avg: Vec<String>,
    #[serde(default)]
    min: Vec<String>,
    #[serde(default)]
    max: Vec<String>,
    /// How many groups to list, 1 to 1000 (default 100), largest first. group_total in the answer is how many
    /// groups there are in all.
    group_limit: Option<usize>,
    /// Groups to skip first: the next page of a list of groups that did not fit.
    group_offset: Option<usize>,
}

fn aggregate_records(conn: &Connection, a: AggregateRecords) -> Result<Value, String> {
    let def = collection_def_for_read(conn, &a.collection)?;
    let q = Query {
        filters: a.filter.as_ref().map(|f| query::parse_filter_in(&def, f, true)).transpose()?.unwrap_or_default(),
        status: a.status.unwrap_or_default(),
        limit: 1,
        search: a.search,
        scan: true,
        ..Default::default()
    };
    query::totals(conn, &def, &q, false, &query::Totals { group_by: a.group_by, sum: a.sum, avg: a.avg, min: a.min, max: a.max, group_limit: a.group_limit, group_offset: a.group_offset })
}

fn query_records(conn: &Connection, a: QueryRecords) -> Result<Value, String> {
    let def = collection_def_for_read(conn, &a.collection)?;
    let q = Query {
        filters: a.filter.as_ref().map(|f| query::parse_filter_in(&def, f, true)).transpose()?.unwrap_or_default(),
        status: a.status.unwrap_or_default(),
        sort: a.sort.map(|s| match s.strip_prefix('-') {
            Some(f) => (f.to_string(), true),
            None => (s, false),
        }),
        limit: a.limit.unwrap_or(20),
        offset: a.offset.unwrap_or(0),
        owner: a.owner,
        search: a.search,
        scan: true,
        ..Default::default()
    };
    let live = a.live == Some(true);
    let q = if live { Query { status: vec![], ..q } } else { q };
    let item = |r: query::Row| json!({ "id": r.id, "status": r.status, "owner": r.owner, "updated_at": query::iso(&r.updated_at), "data": r.doc });
    if a.total == Some(false) {
        let (rows, more) = query::page(conn, &def, &q, live)?;
        return Ok(json!({ "items": rows.into_iter().map(item).collect::<Vec<_>>(), "more": more }));
    }
    let (rows, total) = query::run(conn, &def, &q, live)?;
    let more = q.offset + (rows.len() as i64) < total;
    Ok(json!({ "items": rows.into_iter().map(item).collect::<Vec<_>>(), "total": total, "more": more }))
}

/// More than this many records of one collection waiting are listed as one line (`pending_view`).
const PENDING_EACH: usize = 20;

/// `list_pending`: what waits, a collection's records as one line once there are more than a few, with how many
/// were added, changed and are to be removed, and which fields changed.
fn pending_view(conn: &Connection) -> Result<Value, String> {
    let all = changes::pending(conn)?;
    let fail = |e: crate::db::Error| format!("读取待发布清单失败：{e}");
    let mut stmt = conn.prepare("SELECT id, collection FROM records WHERE draft IS NOT NULL OR draft_deleted = 1").map_err(fail)?;
    let of: std::collections::HashMap<i64, String> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?;
    let collection = |p: &changes::Pending| p.target.strip_prefix("record:").and_then(|id| id.parse::<i64>().ok()).and_then(|id| of.get(&id).cloned());
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for p in &all {
        if let Some(c) = collection(p) {
            *counts.entry(c).or_default() += 1;
        }
    }
    let mut out: Vec<Value> = vec![];
    let mut batches: Vec<(String, Value)> = vec![];
    for p in all {
        match collection(&p).filter(|c| counts[c] > PENDING_EACH) {
            None => out.push(json!(p)),
            Some(c) => {
                if !batches.iter().any(|(n, _)| *n == c) {
                    batches.push((c.clone(), json!({ "target": format!("records:{c}"), "kind": "records", "title": format!("集合“{c}”的 {} 条记录", counts[&c]), "count": counts[&c], "created": 0, "changed": 0, "deleted": 0, "fields": [], "note": p.note })));
                }
                let (_, b) = batches.iter_mut().find(|(n, _)| *n == c).expect("just added");
                b[p.kind] = json!(b[p.kind].as_i64().unwrap_or(0) + 1);
                if let Some(fields) = b["fields"].as_array_mut() {
                    for f in p.fields {
                        if !fields.iter().any(|x| x == &json!(f)) {
                            fields.push(json!(f));
                        }
                    }
                }
            }
        }
    }
    out.extend(batches.into_iter().map(|(_, b)| b));
    Ok(Value::Array(out))
}

/// `change_records`: every record chosen, changed as one, or none of them. Drafts, like every admin write.
fn change_records(app: &App, conn: &Connection, actor: &Actor, a: ChangeRecords) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let removing = a.delete == Some(true);
    if usize::from(a.set.is_some()) + usize::from(a.script.is_some()) + usize::from(removing) + usize::from(a.owner_to.is_some()) != 1 {
        return Err("set、script、delete、owner_to 四个里给一个：set 给所有记录同样的值，script 按每条记录算出新值，delete: true 把它们都标成待删除，owner_to 把它们转给另一个会员。".into());
    }
    if let Some(to) = a.owner_to {
        crate::members::by_id(conn, to).ok_or_else(|| format!("没有编号为 {to} 的会员：用 list_members 看会员的编号。"))?;
    }
    let def = changes::effective_def(conn, &a.collection)?;
    let mut q = Query {
        filters: a.filter.as_ref().map(|f| query::parse_filter_in(&def, f, true)).transpose()?.unwrap_or_default(),
        status: a.status.unwrap_or_default(),
        sort: Some(a.sort.as_deref().map_or(("id".into(), false), |s| match s.strip_prefix('-') {
            Some(f) => (f.to_string(), true),
            None => (s.to_string(), false),
        })),
        limit: 100,
        owner: a.owner,
        search: a.search,
        ids: a.ids,
        scan: true,
        ..Default::default()
    };
    let wanted = match a.limit {
        Some(n) if (1..=MAX_BATCH).contains(&n) => Some(n),
        Some(n) => return Err(format!("limit 是 1 到 {MAX_BATCH} 之间的条数，收到的是 {n}。")),
        None => None,
    };
    let mut rows = vec![];
    loop {
        let (page, more) = query::page(conn, &def, &q, false)?;
        rows.extend(page);
        if let Some(n) = wanted.filter(|n| rows.len() >= *n) {
            rows.truncate(n);
            break;
        }
        if rows.len() > MAX_BATCH {
            return Err(format!("符合条件的记录超过 {MAX_BATCH} 条，一次最多改 {MAX_BATCH} 条：把条件收窄（比如按编号或时间分段），分几次做。什么都没有改。"));
        }
        if !more {
            break;
        }
        q.offset += q.limit;
    }
    // A record waiting to be deleted is neither changed (that would take the deletion back) nor deleted twice.
    rows.retain(|r| r.status != "deleting");
    let done = |changed: usize, sample: Vec<Value>| {
        let targets: Vec<String> = if changed > 0 { vec![format!("records:{}", a.collection)] } else { vec![] };
        json!({ "matched": rows.len(), "changed": changed, "sample": sample, "publish_targets": targets })
    };
    let fail = |e: crate::db::Error| format!("写入失败：{e}");
    let tx = conn.unchecked_transaction().map_err(fail)?;
    // Handing records to another member waits for a person's yes like any change: it is who may see them. A record
    // with no draft gets one, as it is, so that it waits to be published.
    if let Some(to) = a.owner_to {
        let moved: Vec<&query::Row> = rows.iter().filter(|r| r.owner != Some(to)).collect();
        for r in &moved {
            if r.status == "published" {
                let base = changes::to_current(conn, &a.collection, &r.raw)?;
                changes::save_draft(&tx, actor, &Target::Record(r.id), &base, note)?;
            }
        }
        for some in moved.chunks(500) {
            let list = some.iter().map(|r| r.id.to_string()).collect::<Vec<_>>().join(", ");
            tx.execute(&format!("UPDATE records SET draft_owner = ?1 WHERE id IN ({list})"), [to]).map_err(fail)?;
        }
        tx.commit().map_err(fail)?;
        let sample: Vec<Value> = moved.iter().take(5).map(|r| json!({ "id": r.id, "before": { "owner": r.owner }, "after": { "owner": to } })).collect();
        return Ok(done(moved.len(), sample));
    }
    if removing {
        for r in &rows {
            changes::mark_deleted_in(&tx, actor, &Target::Record(r.id), note).map_err(|e| format!("记录 {}：{e} 什么都没有改。", r.id))?;
        }
        tx.commit().map_err(fail)?;
        let sample = rows.iter().take(5).map(|r| json!({ "id": r.id, "before": r.doc })).collect();
        return Ok(done(rows.len(), sample));
    }
    // What each record is now, as drafts see it: its draft, or its live copy brought to the definition drafts follow.
    let bases: Vec<Value> = rows
        .iter()
        .map(|r| if r.status == "published" { changes::to_current(conn, &a.collection, &r.raw) } else { Ok(r.raw.clone()) })
        .collect::<Result<_, _>>()?;
    let wanted: Vec<Value> = match (&a.set, &a.script) {
        (Some(set), _) => vec![set.clone(); rows.len()],
        (_, Some(script)) => {
            let shown: Vec<Value> = rows
                .iter()
                .zip(&bases)
                .map(|(r, b)| {
                    let mut v = project(&def, b);
                    v["id"] = json!(r.id);
                    v
                })
                .collect();
            crate::func::compute(script, &shown)?
        }
        _ => unreachable!("one of the three, checked above"),
    };
    let uploads = app.data_dir.join("uploads");
    let (mut changed, mut sample) = (0, vec![]);
    for ((r, base), data) in rows.iter().zip(&bases).zip(&wanted) {
        let at = |e: String| format!("记录 {}：{e} 什么都没有改。", r.id);
        let mut data = match data {
            Value::Null => continue,
            Value::Object(o) => o.clone(),
            other => return Err(at(format!("要改的字段要写成一个对象 {{字段: 新值}}，收到的是 {other}。"))),
        };
        // A script that hands the record back whole hands back its id too, which is no field.
        data.remove("id");
        let data = Value::Object(data);
        let doc = own_links(&tx, &app.origin, &def, normalize(&def, base, &data).map_err(at)?);
        if doc == *base {
            continue;
        }
        crate::media::check_fields(&uploads, &def, &data).map_err(at)?;
        changes::check_unique(&tx, &def, Some(r.id), &doc, false).map_err(at)?;
        check_relations(&tx, &def, &data).map_err(at)?;
        changes::save_draft(&tx, actor, &Target::Record(r.id), &doc, note).map_err(at)?;
        changed += 1;
        if sample.len() < 5 {
            let (before, after) = (project(&def, base), project(&def, &doc));
            let moved: Vec<&String> = after.as_object().into_iter().flat_map(|o| o.keys()).filter(|k| before.get(*k) != after.get(*k)).collect();
            let pick = |v: &Value| moved.iter().map(|k| ((*k).clone(), v.get(*k).cloned().unwrap_or(Value::Null))).collect::<serde_json::Map<_, _>>();
            sample.push(json!({ "id": r.id, "before": pick(&before), "after": pick(&after) }));
        }
    }
    tx.commit().map_err(fail)?;
    Ok(done(changed, sample))
}

// ---- publish and history tools ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TargetArgs {
    /// `collection:<name>`, `record:<id>`, `view:<name>`, `file:<path>` or `notes`.
    target: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Publish {
    /// Targets to publish; leave out to publish everything you are allowed to.
    targets: Option<Vec<String>>,
    note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DiscardDraft {
    /// `record:12`, `file:index.html`, or `records:<collection>` for every record of it with a draft.
    target: Option<String>,
    /// Several at once, written the same way.
    targets: Option<Vec<String>>,
    /// Why, for whoever reads the session later; not stored.
    note: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListReleases {
    /// 1 to 100, default 20.
    limit: Option<i64>,
    /// true: the site's own live writes too (a visitor's, a member's, a function's).
    all: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct UndoRelease {
    /// The release's number, as list_releases gives it.
    release_id: i64,
    note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RestoreVersion {
    target: String,
    version_id: i64,
    note: String,
}

/// Structure objects (collections, views, the site notes) need the structure scope on top of the tool's own.
fn check_structure_scope(actor: &Actor, target: &Target) -> Result<(), String> {
    if actor.can(changes::own_scope(target)) {
        return Ok(());
    }
    Err(format!("“{}”没有权限改动“{target}”：它属于结构，需要 structure 权限。", actor.name))
}

fn publish(conn: &Connection, actor: &Actor, a: Publish) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let targets = a.targets.map(|list| changes::expand(conn, &list)?.iter().map(|t| Target::parse(t)).collect::<Result<Vec<_>, _>>()).transpose()?;
    let release = changes::publish(conn, actor, targets.as_deref(), note)?;
    Ok(json!({ "release_id": release.id, "published": changes::describe(conn, &release.published), "skipped": release.skipped }))
}

fn list_versions(conn: &Connection, a: TargetArgs) -> Result<Value, String> {
    Ok(json!(changes::versions(conn, &Target::parse(&a.target)?)?))
}

fn restore_version(conn: &Connection, actor: &Actor, a: RestoreVersion) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let target = Target::parse(&a.target)?;
    check_structure_scope(actor, &target)?;
    changes::restore(conn, actor, &target, a.version_id, note)?;
    Ok(json!({ "target": a.target, "status": changes::target_status(conn, &target)? }))
}

fn undo_release(conn: &Connection, actor: &Actor, a: UndoRelease) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    // Structure the release changed needs the structure scope to be put back, as to be changed.
    let mut stmt = conn.prepare("SELECT target FROM versions WHERE release_id = ?1").map_err(|e| format!("读取发布记录失败：{e}"))?;
    let targets: Vec<String> = stmt.query_map([a.release_id], |r| r.get(0)).map_err(|e| e.to_string())?.collect::<Result<_, _>>().map_err(|e| e.to_string())?;
    for t in &targets {
        check_structure_scope(actor, &Target::parse(t)?)?;
    }
    let (back, left) = changes::undo(conn, actor, a.release_id, note)?;
    Ok(json!({ "put_back": changes::describe(conn, &back), "left": left, "publish_targets": changes::compact(conn, &back) }))
}

fn discard_draft(conn: &Connection, actor: &Actor, a: TargetArgs) -> Result<Value, String> {
    if a.target.starts_with("records:") {
        let all = changes::expand(conn, std::slice::from_ref(&a.target))?;
        for t in &all {
            changes::discard(conn, &Target::parse(t)?)?;
        }
        return Ok(json!({ "target": a.target, "discarded": all.len() }));
    }
    let target = Target::parse(&a.target)?;
    check_structure_scope(actor, &target)?;
    changes::discard(conn, &target)?;
    Ok(json!({ "target": a.target, "status": changes::target_status(conn, &target)? }))
}

// ---- views and site notes ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetView {
    name: String,
    title: String,
    collection: String,
    columns: Vec<String>,
    #[serde(default)]
    filters: Vec<String>,
    #[serde(default)]
    sort: Option<String>,
    #[serde(default)]
    actions: Vec<Action>,
    /// table (default), cards (a grid with picture, title, subtitle) or list.
    #[serde(default)]
    layout: crate::schema::Layout,
    /// Cards and lists: the field used as each item's title (default: the first column).
    title_field: Option<String>,
    subtitle_field: Option<String>,
    /// Cards: a media field shown as the picture.
    image_field: Option<String>,
    /// comfortable (default) or compact.
    #[serde(default)]
    density: crate::schema::Density,
    /// An indexed select field: one section per option.
    group_by: Option<String>,
    note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeleteView {
    name: String,
    note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetMemberLogin {
    enabled: bool,
    note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CheckPage {
    /// The page's address: "/" is the home page, "/about" is about.html. A query may follow: "/news?page=2".
    path: String,
    /// See the page as this member would (the `member` its template gets): any attributes you like, such as
    /// {"name": "王老师", "kind": "teacher", "class": 3}. The member need not exist; with the `id` of one who
    /// does, what is stored about them is filled in under what you give. Left out: a visitor.
    member: Option<Value>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RunFunction {
    /// The function's address: "/_fn/add" for the file _fn/add.js.
    pub(crate) path: String,
    /// GET (default), POST, …
    pub(crate) method: Option<String>,
    /// The query string as an object: {"page": "2"}.
    pub(crate) query: Option<Value>,
    /// The request body, as the function gets it in req.body.
    pub(crate) body: Option<Value>,
    /// Run as this member (req.member); leave out for a visitor.
    pub(crate) member_id: Option<i64>,
    /// Run as a member who need not exist (req.member), with any attributes: {"email": "t@example.com",
    /// "kind": "teacher"}. For trying things before anyone has signed up. With the `id` of a member who does
    /// exist, what is stored about them is filled in under what you give. Give this or member_id, not both.
    pub(crate) member: Option<Value>,
    /// Request headers, as the function gets them in req.headers: {"x-signature": "sha256=…"}. Names are
    /// lower-cased; cookie, authorization and forwarding headers are left out, as they are live.
    pub(crate) headers: Option<Value>,
    /// The request body as text, exactly as it would arrive (req.raw): for a function that checks a signature
    /// over it. Without `body`, req.body is this text read as JSON.
    pub(crate) raw: Option<String>,
    /// true: run it the way a timer would call it (req.method "TIMER", req.timer {name, due}, no member, no
    /// request). The path may then be a file that has no address, like "/_fn/_jobs/sweep".
    pub(crate) timer: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetTimer {
    /// Its name, like "release_stock": lower-case letters, digits and underscores.
    name: String,
    /// What it calls: a function's address ("/_fn/sweep"), or a file that has no address because its name or
    /// its folder starts with _ ("/_fn/_jobs/sweep" for _fn/_jobs/sweep.js), so nobody outside can call it.
    path: String,
    /// Run every this many minutes, 1 at least. With `at`: 1440 for every day.
    every_minutes: i64,
    /// For a daily job, the time of day it runs at: "HH:MM", like "03:00".
    at: Option<String>,
    /// How many minutes the zone of `at` is ahead of UTC (480 for China); 0 when left out.
    tz_offset_minutes: Option<i64>,
    note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetRoutine {
    /// Lowercase letters, digits, underscores.
    name: String,
    /// What to tell the assistant at each time, in the admin's terms: "把昨天的订单汇总成一篇公告，发在新闻里".
    instruction: String,
    /// How often, in minutes: 1440 a day, 10080 a week, at least 60.
    every_minutes: i64,
    /// The time of day, "08:00", in the zone of tz_offset_minutes.
    at: Option<String>,
    /// How many minutes the zone is ahead of UTC: Beijing 480.
    tz_offset_minutes: Option<i64>,
    /// For a weekly one: 1 Monday … 7 Sunday.
    weekday: Option<u8>,
    /// "ask" (default): what it changes waits for a person's yes. "direct": published at once; give approval.
    publish: Option<String>,
    /// With publish "direct": the admin's own words in this conversation that let it publish directly, exactly as
    /// typed ("做完直接发布").
    approval: Option<String>,
    note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeleteRoutine {
    name: String,
    note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeleteTimer {
    name: String,
    note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FunctionLog {
    /// Only this function's runs, by its address ("/_fn/add").
    path: Option<String>,
    /// 1 to 100, default 20.
    limit: Option<i64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetEnd {
    /// The folder its files live in and its address: "teacher" holds teacher/… and answers at /teacher/.
    name: String,
    /// What people call it, like 老师端. Required for a new one.
    title: Option<String>,
    /// Who may open its pages and call its functions: "public" (default), "members" (anyone logged in), or a
    /// condition on the member such as "member.kind == 'teacher'" (member.id, member.email, member.name and the
    /// attributes set with set_member_data; == != < <= > >=, and, or, not).
    enter: Option<String>,
    note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeleteEnd {
    name: String,
    note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetMemberData {
    id: i64,
    /// The attributes to change: text, numbers or booleans by name; null removes one.
    data: Value,
    note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListMembers {
    /// active or disabled
    status: Option<String>,
    /// Matches email or name.
    query: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetMemberStatus {
    id: i64,
    /// active or disabled
    status: String,
    note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetSiteSettings {
    /// An import map object ({"imports": {...}}), or null for none. Leave out to keep it.
    #[serde(default, deserialize_with = "present")]
    import_map: Option<Option<Value>>,
    /// Origins scripts may load from, like ["https://esm.sh"]; null for the default. Leave out to keep it.
    #[serde(default, deserialize_with = "present")]
    script_origins: Option<Option<Value>>,
    /// The site's name, shown in page titles, the built-in pages and the admin; null for the default. Leave out to keep it.
    #[serde(default, deserialize_with = "present")]
    name: Option<Option<Value>>,
    /// The site's languages, the default first: {"list": [{"code": "zh", "name": "中文"}, {"code": "en", "name": "English",
    /// "domain": "example.com"?, "fallback": []?}], "sync": true?}. null for a single-language site.
    #[serde(default, deserialize_with = "present")]
    languages: Option<Option<Value>>,
    /// Template text per language, for `{{ "关于我们"|t }}`: {"en": {"关于我们": "About us"}, "ja": {…}}. null to clear.
    #[serde(default, deserialize_with = "present")]
    strings: Option<Option<Value>>,
    note: String,
}

/// The site's front-end options as drafts see them (the draft if there is one), with each one's status.
fn get_site_settings(conn: &Connection) -> Result<Value, String> {
    let get = |k: &str| -> Result<Value, String> {
        let target = Target::Setting(k.into());
        Ok(json!({ "value": changes::setting(conn, k, true), "status": changes::target_status(conn, &target)? }))
    };
    Ok(json!({ "name": get("site_name")?, "languages": get("languages")?, "strings": get("strings")?,
        "import_map": get("import_map")?, "script_origins": get("script_origins")? }))
}

fn set_site_settings(conn: &Connection, actor: &Actor, a: SetSiteSettings) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let origin_ok = |o: &str| {
        let rest = o.strip_prefix("https://").or_else(|| o.strip_prefix("http://"));
        rest.is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_alphanumeric() || b".-:".contains(&b)))
    };
    let mut writes: Vec<(&str, Option<String>)> = vec![];
    if let Some(n) = a.name {
        match n.as_ref().map(|v| v.as_str().map(str::trim)) {
            Some(None) => return Err("name 要是一段文字，或者 null 恢复默认。".into()),
            None | Some(Some("")) => writes.push(("site_name", None)),
            Some(Some(n)) if n.chars().count() <= 60 => writes.push(("site_name", Some(json!(n).to_string()))),
            Some(Some(_)) => return Err("站点名称太长：最多 60 个字符。".into()),
        }
    }
    if let Some(l) = a.languages {
        match l {
            None | Some(Value::Null) => writes.push(("languages", None)),
            Some(v) => {
                let langs: crate::langs::Languages = serde_json::from_value(v.clone()).map_err(|e| format!("languages 的格式不对：{e}。要形如 {{\"list\": [{{\"code\": \"zh\", \"name\": \"中文\"}}, {{\"code\": \"en\", \"name\": \"English\"}}]}}。"))?;
                crate::langs::check(&langs)?;
                writes.push(("languages", Some(json!(langs).to_string())));
            }
        }
    }
    if let Some(s) = a.strings {
        match s {
            None | Some(Value::Null) => writes.push(("strings", None)),
            Some(Value::Object(o)) if o.values().all(|t| t.as_object().is_some_and(|t| t.values().all(Value::is_string))) => {
                writes.push(("strings", Some(Value::Object(o).to_string())))
            }
            Some(_) => return Err("strings 要形如 {\"en\": {\"关于我们\": \"About us\"}}。".into()),
        }
    }
    if let Some(m) = a.import_map {
        let m = m.unwrap_or(Value::Null);
        match m {
            Value::Null => writes.push(("import_map", None)),
            Value::Object(ref o) if o.get("imports").is_none_or(Value::is_object) && o.get("scopes").is_none_or(Value::is_object) => {
                writes.push(("import_map", Some(m.to_string())))
            }
            _ => return Err("import_map 要形如 {\"imports\": {\"react\": \"https://esm.sh/react@19\"}}。".into()),
        }
    }
    if let Some(l) = a.script_origins {
        match l.unwrap_or(Value::Null) {
            Value::Null => writes.push(("script_origins", None)),
            Value::Array(items) => {
                let mut list = vec![];
                for o in items {
                    let s = o.as_str().unwrap_or("").trim().trim_end_matches('/').to_string();
                    if !origin_ok(&s) {
                        return Err(format!("script_origins 里的 {o} 不是来源网址：要形如 https://esm.sh，不带路径。"));
                    }
                    list.push(s);
                }
                writes.push(("script_origins", Some(json!(list).to_string())));
            }
            _ => return Err("script_origins 要是一组网址，比如 [\"https://esm.sh\"]。".into()),
        }
    }
    // Drafts like everything else: the live site changes only when a person publishes.
    for (k, v) in writes {
        let target = Target::Setting(k.into());
        match v {
            Some(v) => changes::save_draft(conn, actor, &target, &serde_json::from_str::<Value>(&v).map_err(|e| e.to_string())?, note)?,
            None if changes::target_status(conn, &target)? != "deleted" => changes::mark_deleted(conn, actor, &target, note)?,
            None => {}
        }
    }
    get_site_settings(conn)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetSiteNotes {
    text: String,
    note: String,
}

fn list_views(conn: &Connection) -> Result<Value, String> {
    let fail = |e: crate::db::Error| format!("读取界面失败：{e}");
    let mut stmt = conn
        .prepare("SELECT name, published, draft, draft_deleted FROM views WHERE published IS NOT NULL OR draft IS NOT NULL ORDER BY name")
        .map_err(fail)?;
    let rows: Vec<(String, Option<String>, Option<String>, bool)> =
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?;
    let mut out = vec![];
    for (name, published, draft, deleting) in rows {
        let status = changes::status(published.is_some(), draft.is_some(), deleting);
        let json = draft.or(published).unwrap_or_default();
        let def: Value = serde_json::from_str(&json).map_err(|e| format!("界面“{name}”的定义已损坏：{e}"))?;
        out.push(json!({ "definition": def, "status": status }));
    }
    Ok(Value::Array(out))
}

fn set_view(conn: &Connection, actor: &Actor, a: SetView) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let view = ViewDef {
        name: a.name,
        title: a.title,
        collection: a.collection,
        columns: a.columns,
        filters: a.filters,
        sort: a.sort,
        actions: a.actions,
        layout: a.layout,
        title_field: a.title_field,
        subtitle_field: a.subtitle_field,
        image_field: a.image_field,
        density: a.density,
        group_by: a.group_by,
    };
    let def = changes::effective_def(conn, &view.collection)?;
    check_view(&view, &def)?;
    let target = Target::View(view.name.clone());
    if changes::target_status(conn, &target)? == "deleting" {
        return Err(format!("界面“{}”正等待删除，不能修改：如要保留它，请先对 view:{} 调用 discard_draft 放弃删除。", view.name, view.name));
    }
    changes::save_draft(conn, actor, &target, &json!(view), note)?;
    Ok(json!({ "name": view.name, "status": changes::target_status(conn, &target)? }))
}

fn delete_view(conn: &Connection, actor: &Actor, a: DeleteView) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let target = Target::parse(&format!("view:{}", a.name))?;
    if changes::target_status(conn, &target)? == "deleted" {
        return Err(format!("界面“{}”不存在或已删除，请先用 list_views 查看现有界面。", a.name));
    }
    changes::mark_deleted(conn, actor, &target, note)?;
    Ok(json!({ "name": a.name, "status": changes::target_status(conn, &target)? }))
}

fn get_site_notes(conn: &Connection) -> Result<Value, String> {
    let row: Option<(Option<String>, Option<String>)> = conn
        .query_row("SELECT published, draft FROM notes WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .map_err(|e| format!("读取站点说明失败：{e}"))?;
    let (published, draft) = row.unwrap_or_default();
    let status = if published.is_none() && draft.is_none() { "published" } else { changes::status(published.is_some(), draft.is_some(), false) };
    let text = match draft.or(published) {
        Some(json) => serde_json::from_str::<String>(&json).map_err(|e| format!("站点说明已损坏：{e}"))?,
        None => String::new(),
    };
    Ok(json!({ "text": text, "status": status }))
}

fn set_site_notes(conn: &Connection, actor: &Actor, a: SetSiteNotes) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let n = a.text.chars().count();
    if n > MAX_NOTES {
        return Err(format!("站点说明太长：最多 {MAX_NOTES} 个字符，现在有 {n} 个，请缩短。"));
    }
    changes::save_draft(conn, actor, &Target::Notes, &json!(a.text), note)?;
    Ok(json!({ "status": changes::target_status(conn, &Target::Notes)? }))
}

// ---- media ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct UploadMedia {
    /// Only used in error messages; the stored name and type come from the content.
    filename: String,
    data_base64: String,
}

fn upload_media(app: &App, a: UploadMedia) -> Result<Value, String> {
    use base64::Engine;
    // Reject before decoding: base64 is 4/3 the size of the bytes.
    // Some clients wrap base64 at 76 characters; line breaks and spaces are not part of the data.
    let data: String = a.data_base64.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if data.len() > crate::media::MAX_BYTES_INLINE / 3 * 4 + 8 {
        return Err(format!("“{}”太大：通过工具上传最大 {} MB，更大的文件请用 POST /api/v1/media。", a.filename, crate::media::MAX_BYTES_INLINE >> 20));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&data)
        .map_err(|e| format!("“{}”的 data_base64 不是有效的 base64：{e}。", a.filename))?;
    if bytes.len() > crate::media::MAX_BYTES_INLINE {
        return Err(format!("“{}”太大：通过工具上传最大 {} MB，更大的文件请用 POST /api/v1/media。", a.filename, crate::media::MAX_BYTES_INLINE >> 20));
    }
    Ok(crate::media::stored(app, crate::media::store_upload(app, &a.filename, &bytes)?))
}

// ---- site files ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PathArgs {
    path: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetTranslation {
    id: i64,
    /// A language of the site other than the default, like "en".
    lang: String,
    /// The translated text fields, like {"title": "...", "body": "<p>...</p>"}; an empty string removes one.
    #[serde(default)]
    data: Value,
    /// This language's address segment; made from the translated title when left out the first time.
    slug: Option<String>,
    /// true: the record does not appear in this language at all.
    hide: Option<bool>,
    note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TranslationStatus {
    /// One collection; all when left out.
    collection: Option<String>,
    /// One language; all of the site's other languages when left out.
    lang: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SchedulePublish {
    /// When, like "2026-12-01 09:00".
    at: String,
    /// How many minutes the zone of `at` is ahead of UTC (480 for China); 0 when left out.
    tz_offset_minutes: Option<i64>,
    /// Which pending changes, like ["record:3", "file:index.html"]; leave out for everything pending at that time.
    targets: Option<Vec<String>>,
    /// Why: goes into the release history.
    note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct IdArgs {
    id: i64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Search {
    /// What to look for: words or Chinese text.
    q: String,
    /// Only this collection.
    collection: Option<String>,
    /// At most this many hits, 1 to 50 (default 20).
    limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct WriteSiteFile {
    path: String,
    content: String,
    note: String,
    /// true only after the user agreed that hand edits from the canvas on elements this write removes or
    /// changes may be dropped.
    #[serde(default)]
    replace_hand_edits: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EditSiteFile {
    path: String,
    /// Text that is in the file now, exactly as it is written there.
    find: String,
    /// What it becomes.
    replace: String,
    /// Replace every place `find` is found. Without it, `find` must be found exactly once.
    #[serde(default)]
    all: bool,
    note: String,
    /// true only after the user agreed that hand edits from the canvas on elements this edit changes may be dropped.
    #[serde(default)]
    replace_hand_edits: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeleteSiteFile {
    path: String,
    note: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct UploadSiteBundle {
    zip_base64: String,
    note: String,
    /// Also delete live files that are not in the bundle.
    #[serde(default)]
    replace: bool,
    /// true only after the user agreed that hand edits from the canvas that no longer match may be dropped.
    #[serde(default)]
    replace_hand_edits: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct WrapProject {
    /// The 端 it goes into: its folder and address (/<end>/). Empty: the site itself.
    #[serde(default)]
    end: String,
    /// The 端's title for people, needed when the 端 is new.
    title: Option<String>,
    zip_base64: String,
    note: String,
    /// Also delete this 端's files that the project no longer has (functions under _fn are kept).
    #[serde(default)]
    replace: bool,
    /// true only after the user agreed that hand edits from the canvas that no longer match may be dropped.
    #[serde(default)]
    replace_hand_edits: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CheckEnd {
    /// The 端's name; empty for the site itself.
    #[serde(default)]
    end: String,
}

/// (status, current content) of a site file that exists; the draft copy when there is one.
fn site_file(conn: &Connection, path: &str) -> Result<Option<(&'static str, String)>, String> {
    let row: Option<(Option<String>, Option<String>, bool)> = conn
        .query_row("SELECT published, draft, draft_deleted FROM site_files WHERE path = ?1", [path], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()
        .map_err(|e| format!("读取站点文件“{path}”失败：{e}"))?;
    let Some((published, draft, deleting)) = row.filter(|(p, d, _)| p.is_some() || d.is_some()) else { return Ok(None) };
    let status = changes::status(published.is_some(), draft.is_some(), deleting);
    let json = draft.or(published).unwrap_or_default();
    let content = serde_json::from_str(&json).map_err(|e| format!("站点文件“{path}”已损坏：{e}"))?;
    Ok(Some((status, content)))
}

fn no_file(path: &str) -> String {
    format!("站点文件“{path}”不存在或已删除，请先用 list_site_files 查看现有文件。")
}

fn list_site_files(conn: &Connection) -> Result<Value, String> {
    let fail = |e: crate::db::Error| format!("读取站点文件失败：{e}");
    let mut stmt = conn.prepare("SELECT path FROM site_files WHERE published IS NOT NULL OR draft IS NOT NULL ORDER BY path").map_err(fail)?;
    let paths: Vec<String> = stmt.query_map([], |r| r.get(0)).map_err(fail)?.collect::<Result<_, _>>().map_err(fail)?;
    let mut out = vec![];
    for path in paths {
        let Some((status, content)) = site_file(conn, &path)? else { continue };
        if crate::site::is_binary(&path) {
            let bytes = crate::site::decode_binary(&content).map_or(0, |b| b.len());
            out.push(json!({ "path": path, "status": status, "bytes": bytes, "binary": true }));
        } else {
            out.push(json!({ "path": path, "status": status, "bytes": content.len(), "lines": content.lines().count() }));
        }
    }
    Ok(Value::Array(out))
}

fn get_site_file(conn: &Connection, a: PathArgs) -> Result<Value, String> {
    crate::site::check_path(&a.path)?;
    let (status, content) = site_file(conn, &a.path)?.ok_or_else(|| no_file(&a.path))?;
    let mut out = json!({ "path": a.path, "status": status, "content": content, "binary": crate::site::is_binary(&a.path) });
    let edits = crate::canvas::edits_of(&changes::setting(conn, crate::canvas::KEY, true), &a.path);
    if !edits.is_empty() {
        // What the user changed by hand on the canvas, element by element (`<path>#<n>`: the n-th start tag).
        out["hand_edits"] = json!(edits);
    }
    Ok(out)
}

fn file_status(conn: &Connection, path: &str) -> Result<&'static str, String> {
    changes::target_status(conn, &Target::File(path.to_string()))
}

fn write_site_file(conn: &Connection, actor: &Actor, a: WriteSiteFile) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    // Base64 may arrive wrapped in lines; it is stored as one.
    let content = if crate::site::is_binary(&a.path) { a.content.split_whitespace().collect() } else { a.content };
    crate::site::check_file(&a.path, &content)?;
    crate::func::check_imports(conn, &a.path, &content)?;
    changes::check_file_count(conn, std::slice::from_ref(&a.path))?;
    store_site_file(conn, actor, &a.path, content, note, a.replace_hand_edits)?;
    Ok(json!({ "path": a.path, "status": file_status(conn, &a.path)? }))
}

/// Stages a checked file as a draft, hand edits from the canvas following their elements into it.
fn store_site_file(conn: &Connection, actor: &Actor, path: &str, content: String, note: &str, replace_hand_edits: bool) -> Result<(), String> {
    let files = [(path.to_string(), content)];
    let canvas = follow_hand_edits(conn, &files, replace_hand_edits)?;
    changes::stage_file(conn, actor, path, &files[0].1, note)?;
    if let Some(doc) = canvas {
        changes::save_draft(conn, actor, &Target::Setting(crate::canvas::KEY.into()), &doc, note)?;
    }
    Ok(())
}

fn edit_site_file(conn: &Connection, actor: &Actor, a: EditSiteFile) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    crate::site::check_path(&a.path)?;
    if crate::site::is_binary(&a.path) {
        return Err(format!("“{}”是二进制文件，不能改其中一段：用 write_site_file 整个换掉。", a.path));
    }
    let (_, old) = site_file(conn, &a.path)?.filter(|(status, _)| *status != "deleting").ok_or_else(|| no_file(&a.path))?;
    if a.find.is_empty() {
        return Err("find 不能为空：写上文件里现有的、要被换掉的那段文字。".into());
    }
    let places = old.matches(a.find.as_str()).count();
    if places == 0 {
        return Err(format!("没有在“{}”里找到 find 的这段文字：它要和文件里的一字不差，空格和引号也算。", a.path));
    }
    if places > 1 && !a.all {
        return Err(format!("find 的这段文字在“{}”里有 {places} 处：多带一点前后的文字让它只对上一处，或者传 all: true 全部替换。什么都没有改。", a.path));
    }
    let new = old.replace(a.find.as_str(), &a.replace);
    // A file that came in with a wrapped project may stay as large as it came.
    crate::site::check_file_within(&a.path, &new, crate::site::MAX_BINARY_BYTES)?;
    crate::func::check_imports(conn, &a.path, &new)?;
    let bytes = new.len();
    store_site_file(conn, actor, &a.path, new, note, a.replace_hand_edits)?;
    Ok(json!({ "path": a.path, "replaced": places, "bytes": bytes, "status": file_status(conn, &a.path)? }))
}

/// Hand edits from the canvas follow their elements into new file contents; the AI may not drop them without
/// the user's say (`replace`). Returns the canvas document to save when it changed.
fn follow_hand_edits(conn: &Connection, files: &[(String, String)], replace: bool) -> Result<Option<Value>, String> {
    let canvas = changes::setting(conn, crate::canvas::KEY, true);
    let mut doc = canvas.clone();
    let mut lost = vec![];
    for (path, content) in files.iter().filter(|(p, _)| p.ends_with(".html")) {
        let old = crate::site::file(conn, crate::site::Mode::Preview, path)?.unwrap_or_default();
        let (moved, gone) = crate::canvas::remap(&doc, path, &old, content);
        doc = moved;
        lost.extend(gone);
    }
    if !lost.is_empty() && !replace {
        let what: Vec<String> = lost.iter().map(|k| format!("{k}（{}）", canvas["els"][k]["fp"].as_str().unwrap_or_default())).collect();
        return Err(format!(
            "没有写入：用户在画板上手动调整过这些元素，这样改写后它们就对不上了：{}。先告诉用户这些手动调整会丢掉，用户同意后带上 replace_hand_edits: true 再写；或者保留这些元素（标签、id、class 和开头的文字不变）。",
            what.join("、")
        ));
    }
    Ok((doc != canvas).then_some(doc))
}

fn delete_site_file(conn: &Connection, actor: &Actor, a: DeleteSiteFile) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    crate::site::check_path(&a.path)?;
    if site_file(conn, &a.path)?.is_none() || file_status(conn, &a.path)? == "deleting" {
        return Err(no_file(&a.path));
    }
    crate::func::check_unused(conn, &a.path)?;
    changes::mark_deleted(conn, actor, &Target::File(a.path.clone()), note)?;
    Ok(json!({ "path": a.path, "status": file_status(conn, &a.path)? }))
}

fn upload_site_bundle(conn: &Connection, actor: &Actor, a: UploadSiteBundle) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let files = crate::site::read_bundle(&zip_bytes(&a.zip_base64)?)?;
    if files.is_empty() {
        return Err("压缩包里没有文件。".into());
    }
    let paths: Vec<String> = files.iter().map(|(p, _)| p.clone()).collect();
    let canvas = follow_hand_edits(conn, &files, a.replace_hand_edits)?;
    let fail = |e: crate::db::Error| format!("写入站点文件失败：{e}");
    let tx = conn.unchecked_transaction().map_err(fail)?;
    let mut deleted = 0;
    if a.replace {
        let live: Vec<String> = tx
            .prepare("SELECT path FROM site_files WHERE published IS NOT NULL AND draft_deleted = 0")
            .and_then(|mut s| s.query_map([], |r| r.get(0))?.collect())
            .map_err(fail)?;
        for path in live.into_iter().filter(|p| !paths.contains(p)) {
            changes::mark_deleted_in(&tx, actor, &Target::File(path), note)?;
            deleted += 1;
        }
    }
    changes::check_file_count(&tx, &paths)?;
    let mut written = 0;
    for (path, content) in &files {
        written += changes::stage_file(&tx, actor, path, content, note)? as usize;
    }
    if let Some(doc) = canvas {
        changes::save_draft(&tx, actor, &Target::Setting(crate::canvas::KEY.into()), &doc, note)?;
    }
    tx.commit().map_err(fail)?;
    Ok(json!({ "files": files.len(), "written": written, "unchanged": files.len() - written, "deleted": deleted }))
}

/// The bytes of a zip sent as base64 in a tool call.
fn zip_bytes(zip_base64: &str) -> Result<Vec<u8>, String> {
    use base64::Engine;
    let data: String = zip_base64.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    // The archive itself can be no bigger than what it may unpack to.
    if data.len() > crate::site::MAX_BUNDLE_BYTES / 3 * 4 + 8 {
        return Err("压缩包太大：最多 50 MB。".into());
    }
    base64::engine::general_purpose::STANDARD.decode(&data).map_err(|e| format!("zip_base64 不是有效的 base64：{e}。"))
}

fn wrap_project(app: &App, conn: &Connection, actor: &Actor, a: WrapProject) -> Result<Value, String> {
    let note = check_note(&a.note)?;
    let end = a.end.trim();
    let wrapped = crate::wrap::prepare(end, &zip_bytes(&a.zip_base64)?)?;
    if wrapped.files.is_empty() {
        return Err(format!("这个项目里没有一个文件能放进来：{}", wrapped.report["skipped"]));
    }
    let paths: Vec<String> = wrapped.files.iter().map(|(p, _)| p.clone()).collect();
    let canvas = follow_hand_edits(conn, &wrapped.files, a.replace_hand_edits)?;
    let fail = |e: crate::db::Error| format!("写入站点文件失败：{e}");
    let tx = conn.unchecked_transaction().map_err(fail)?;
    let ends = crate::ends::load(&tx, true);
    if !end.is_empty() && (a.title.is_some() || !ends.iter().any(|e| e.name == end)) {
        crate::ends::set(&tx, actor, end, a.title, None, note)?;
    }
    let mut deleted = 0;
    if a.replace {
        // What this 端 holds that the project no longer has; what was written here to serve it (functions) stays.
        let now: Vec<String> = tx
            .prepare("SELECT path FROM site_files WHERE draft_deleted = 0 AND (published IS NOT NULL OR draft IS NOT NULL)")
            .and_then(|mut s| s.query_map([], |r| r.get(0))?.collect())
            .map_err(fail)?;
        let mine = |p: &str| if end.is_empty() { crate::ends::of(&ends, p).is_none() } else { p.strip_prefix(end).is_some_and(|rest| rest.starts_with('/')) };
        for path in now.into_iter().filter(|p| mine(p) && !paths.contains(p) && !crate::func::is_fn_path(p)) {
            changes::mark_deleted_in(&tx, actor, &Target::File(path), note)?;
            deleted += 1;
        }
    }
    changes::check_file_count(&tx, &paths)?;
    let mut written = 0;
    for (path, content) in &wrapped.files {
        written += changes::stage_file(&tx, actor, path, content, note)? as usize;
    }
    if let Some(doc) = canvas {
        changes::save_draft(&tx, actor, &Target::Setting(crate::canvas::KEY.into()), &doc, note)?;
    }
    tx.commit().map_err(fail)?;
    let mut out = wrapped.report;
    out["written"] = json!(written);
    out["unchanged"] = json!(paths.len() - written);
    out["deleted"] = json!(deleted);
    out["check"] = crate::wrap::check(app, conn, end)?;
    Ok(out)
}
