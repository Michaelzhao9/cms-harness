# Animation plans · 动画方案

Written by `/improve-animations deep` on 2026-12-01 from an audit of every animation in the admin (eight
categories: purpose, easing, origin, interruptibility, performance, accessibility, cohesion, missed opportunities).
Each file is one self-contained plan for one executor. Plans 001 to 023 were executed on 2026-12-01, one executor
each in its own worktree, every diff read against `review-animations/STANDARDS.md` and tried in a real
browser before it was merged (most with a before-and-after check of the behaviour itself; 006, 015, 017, 019 and
022 by reading the diff and a smoke run only); the table gives the commit of each. How it FEELS has not been
judged by a person yet: each plan's "Feel check" is still to be done by eye. Plan 024 measures and changes nothing: its
results are in `024-results.md`.

这里是整套动画检查之后写出的 24 份方案。001 到 023 已在 2026-12-01 逐份执行：每份由一个执行者在单独的副本里改，改完按标准审过、在真浏览器里试过才合入（大多数做了改前改后的行为对比；006、015、017、019、022 只读了改动并做了冒烟检查），表里写着各自的提交。手感还没有人用眼睛判断过：每份方案里的“Feel check”仍需人来看。024 只测不改，结果在 `024-results.md`。

## Before executing anything · 执行之前（已做）

All plans are stamped `e27fe57` and were written against the **working tree on top of that commit**, which holds
uncommitted motion changes in `src/web/admin.css`, `admin.js`, `ops.css` and `preview.js`. An executor that works in
a fresh worktree starts from committed code only, so **those changes must be committed first**; otherwise the code
the plans quote will not be there and every plan will stop at its first step.

所有方案都是照着“e27fe57 之上、还没提交的那份代码”写的。执行是在单独的副本里做，副本只认已提交的代码，所以**必须先把那批改动提交**，否则每份方案都会在第一步停下。

Run one plan at a time with `/improve-animations execute <number>`, in the order below. Every plan finds its code
by quoted text, not by line number, and stops if the text is not there.

## The plans · 方案一览

| # | Plan | 说的是什么 | Severity | Status |
| --- | --- | --- | --- | --- |
| 001 | [The chat's size is known the moment it is asked for](001-chat-size-knows-where-it-is-going.md) | 对话栏换大小后读到旧状态：对话记录不展开、连点会打断 | HIGH | DONE `023bed2` |
| 002 | [What the keyboard asks for is there at once](002-the-keyboard-gets-no-animation.md) | 键盘操作（Cmd/Ctrl+K、Esc、回车开菜单）不放动画 | HIGH | DONE `7c3c83f` |
| 003 | [The element bar is there at once](003-element-bar-appears-at-once.md) | 选中元素时工具条不再每次“升起”；工具条里小菜单的收起 | HIGH | DONE `cf4fd4d` |
| 004 | [The chat log updates in place](004-chat-log-updates-in-place.md) | AI 回答时不再整段重画；新的一轮对话有进场 | HIGH | DONE `8ba25af` |
| 005 | [The preview overlay moves instead of rebuilding](005-preview-overlay-moves-instead-of-rebuilding.md) | 预览里拖动、滚动、打字时选框不再每帧重建 | HIGH | DONE `aefad26` |
| 006 | [A window resize does one pass](006-window-resize-does-one-pass.md) | 拖动浏览器窗口大小时的连锁重排 | MEDIUM | DONE `cee109a` |
| 007 | [The sidebar's fold answers the press at once](007-sidebar-fold-answers-the-press.md) | 侧栏收起：按下立刻有反馈，只发一次请求 | MEDIUM | DONE `cff9183` |
| 008 | [The parts of a morph swap in step](008-morph-parts-move-in-step.md) | 侧栏、对话栏、工作区、预览一起动时对齐节奏 | MEDIUM | DONE `b0f7a51` |
| 009 | [One thing moves while the AI works](009-one-thing-moves-while-the-ai-works.md) | AI 工作时只留一个转圈；状态词不再每 2.6 秒换一次 | MEDIUM | DONE `4f15753` |
| 010 | [Toasts leave the way they came](010-toasts-leave-the-way-they-came.md) | 提示从哪来回哪去；动的时候毛玻璃降到 16px | MEDIUM | DONE `76f0cf6` |
| 011 | [One way for popovers to open](011-one-way-for-popovers-to-open.md) | 弹层统一成一种开法 | MEDIUM | DONE `941516e` |
| 012 | [Switches and ticks answer like buttons](012-switches-and-ticks-answer-like-buttons.md) | 开关、复选框、单选的按压和滑动 | MEDIUM | DONE `24c2780` |
| 013 | [Reduced motion keeps the fades](013-reduced-motion-keeps-the-fades.md) | “减少动效”只关位移，保留淡入淡出 | MEDIUM | DONE `9bd9551` |
| 014 | [The operations page is still when all is well](014-operations-page-is-still-when-all-is-well.md) | 运维页：正常时不闪，出问题才闪 | MEDIUM | DONE `11f51cf` |
| 015 | [Everything pressable answers a press](015-everything-pressable-answers-a-press.md) | 补齐按下去没反应的按钮 | LOW | DONE `5fb1a23` |
| 016 | [Folds close quicker than they open](016-folds-close-quicker-than-they-open.md) | 折叠：关比开快 | LOW | DONE `a07b7f2` |
| 017 | [Sign-in and the site's button](017-sign-in-and-the-site-button.md) | 登录页和网站自带页面的按钮 | LOW | DONE `5e1bbba` |
| 018 | [Motion housekeeping](018-motion-housekeeping.md) | 清理不生效的规则、重复的动画、过时的注释；时长收成一套刻度 | LOW | DONE `a0f8d37` |
| 019 | [Attachment fade and the count's roll](019-attachment-fade-and-count-roll.md) | 附件图片的淡入、发布数字的滚动 | LOW | DONE `bc73cf3` |
| 020 | [The floating log leaves, and the composer settles](020-floating-log-leaves-and-the-composer-settles.md) | 浮动对话记录的收起；AI 答完时输入区不再跳 | MEDIUM | DONE `2a7c44a` |
| 021 | [The preview keeps its place when it reloads](021-preview-keeps-its-place-when-it-reloads.md) | AI 改完后预览刷新不再跳回顶部 | MEDIUM | DONE `b0b95ae` |
| 022 | [Small arrivals](022-small-arrivals.md) | 五处小东西的进场（跳转小条、已发布小条、附件卡片、保存按钮、拖文件遮罩） | LOW | DONE `42eb5db` |
| 023 | [The preview's width changes without a reload](023-preview-width-changes-without-a-reload.md) | 切换预览宽度不再整页重载 | LOW | DONE `6ca0622` |
| 024 | [Measure what the code cannot show](024-measure-what-code-cannot-show.md) | 只测不改：三项从代码看不出来的性能开销 | MEDIUM | TODO |

## Order of execution · 执行顺序

Many plans edit the same two files (`src/web/admin.css`, `src/web/admin.js`), so they are executed one after
another, never in parallel, each on top of the result of the one before.

1. **001**, then **002** (002 rewrites the `setMode` that 001 produces).
2. **003**, **004**.
3. **005**, then **006** (both in the preview's drawing path; 006 is small).
4. **007**, then **008** (the fold's logic, then the morph's timing).
5. **009**, **019**, **010** (the first of these three to run adds the small `easeOut()` helper; the other two
   reuse it).
6. **011**, **012**.
7. **020**.
8. **013** (must come after 010, 011 and 020: it gives their fades a reduced-motion form).
9. **014**, **015**, **016**, **017** (independent of each other).
10. **021**, **022**, **023** (023 after 007: both touch `animate()`).
11. **018** last (it cleans up what the others leave, and skips any item whose text it no longer finds).
12. **024** after everything (it measures and changes nothing; its results may call for follow-up plans).

## What touches what · 依赖关系

- `setMode` / `mode()` in `admin.js`: 001 → 002.
- `animate()` in `admin.js`: 007 (returns a promise), 023 (a third kind of morph).
- The toolbar menus' rules in `admin.css` (`.menu[open] > .pop`, `.menu::details-content`): 011 rewrites them; 002
  and 013 add rules beside them; 003 deliberately does not touch them (it gives the element bar's menus rules of
  their own).
- The fold rule (`.shell details:not(.menu)::details-content`): 003 changes its selector, 016 its durations; either
  order works.
- The floating log's rules (`.chat-floating .chat.open …`): 001 adds one line, 020 reworks the block and absorbs
  that line, 010 only changes the blur radius, 013 adds the reduced-motion form.
- `dismiss()` in `admin.js`: 010 only.
- `easeOut()` helper: defined by whichever of 009, 010, 019 runs first; 018 then routes the remaining hand-typed
  curves through it.

## After each plan · 每份做完之后

The executor's diff is reviewed against `~/.claude/skills/review-animations/STANDARDS.md`, the plan's own
"Verification" section is run (mechanical commands, then the feel check at 10% playback and under reduced motion),
and this table's Status is set to DONE. `/improve-animations reconcile` re-checks the remaining plans against the
code as it then stands.
