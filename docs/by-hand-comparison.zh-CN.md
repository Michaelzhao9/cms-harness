# 不开对话，手动能做什么：和别家的对比

2026-11-30 核对。别家的每一格都以它们自己的官方文档为准，链接在最后；我们这一列是读代码核对的。

**一句话结论：** 别家手动能做、我们只能靠对话做的，集中在三处：改内容的结构、把列表当表格用、编辑时的手感。三处我们的工具都已经有了，缺的只是不用学就能点的页面。在页面上直接改这件事，我们已经比 Webflow 放得更开。

记号：✓ 有　◐ 有一部分　✗ 没有　码 要写代码才行　？ 官方文档里没写（不等于没有）

## 一、内容的结构

| 能力 | Directus | Strapi | PocketBase | WordPress | Wagtail | Webflow | 我们现在 | 提议 |
|---|---|---|---|---|---|---|---|---|
| 新建一种内容 | ✓ | ✓ 只在开发模式 | ✓ | 码 | 码 | ✓ 在设计器里 | ✓ | 不动 |
| 改字段（名字、类型、必填、不重复、默认、选项） | ◐ 类型和内部名建好就不能改 | ✓ 改类型会清空这个字段 | ◐ | ◐ 只有不分类型的"名/值" | 码 | ◐ 有必填和提示；不重复、默认没写 | 只能对话 | **做**（第一组） |
| 删字段 | ？ | ✓ | ？ | ✗ | 码 | ◐ 没被用到才能删 | 只能对话 | **做** |
| 关联字段（连到另一种内容） | ✓ | ✓ | ◐ | ✗ | 码 | ✓ 每种内容最多 10 个 | 只能对话 | **做** |
| 调字段的先后 | ？ | ✓ 拖动 | ？ | ？ | 码 | ◐ | ✗ | **做** |
| 删一种内容 | ？ | ✓ 只在开发模式 | ？ | 码 | 码 | ◐ 要先删光条目 | 只能对话 | **做**，先问一句 |
| 谁能看 / 提交 / 改 / 删 | ✓ 表格勾选，还能写规则 | ✓ 勾选；条件要写代码 | ✓ 但规则是手打的表达式 | ✗ 角色是固定的 | ✓ 按用户组 | ◐ 按内容分权限只有企业版 | 只能对话 | **做**成几个选项，不写规则 |

## 二、把列表当表格用

| 能力 | Directus | Strapi | PocketBase | WordPress | Wagtail | Webflow | 我们现在 | 提议 |
|---|---|---|---|---|---|---|---|---|
| 点列头排序 | ✓ | ◐ | ？ | ✓ | ◐ 要开发者配 | ✓ | ✗ | **做**（第二组） |
| 按某个字段筛选 | ✓ | ✓ | ？ | ◐ 只有状态、日期、分类 | ✓ | ◐ 只有状态和日期 | 只有搜索和状态 | **做** |
| 选显示哪几列 | ✓ | ✓ | ？ | ✓ | 码 | ✓ | ✗ 固定前五个字段 | **做** |
| 把调好的列表存下来 | ✓ 书签 | ？ | ？ | ？ | ？ | ✗ 筛选不保存 | AI 做的"界面"有，手动没有 | **做**：存下来就是一个"界面"，不另造一套 |
| 选中几条一起删 / 发布 | ◐ | ◐ 批量发布 | ？ | ✓ | ✓ | ✓ | 只能对话 | **做** |
| 复制一条 | ✓ | ？ | ？ | ？ | ✓ | ◐ | ✗ | **做** |
| 一条记录自己的历史，能恢复 | ✓ | 付费，只留 14 到 30 天 | ✗ | ✓ | ✓ | ✗ 只有整站备份 | 版本都存着，只能对话里恢复 | **做**，放在记录页上 |
| 表格导入时更新已有的 | ？ | ✗ 只有命令行，还会清空原数据 | ✗ | ◐ 只有 XML | ◐ | ✓ 按编号对上 | 导出有；导入只会新建 | **建议加**（小） |
| 看板、日历 | ✓ | ？ | ？ | ✗ | ✗ | ✗ | 卡片和列表（AI 做） | 不做 |

## 三、编辑的手感

| 能力 | Directus | Strapi | PocketBase | WordPress | Wagtail | Webflow | 我们现在 | 提议 |
|---|---|---|---|---|---|---|---|---|
| 大段文字，写出来就是看到的样子 | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✗ 是一个 HTML 源码框 | **做**（第三组） |
| 关联的内容靠搜索来挑 | ◐ | ✓ | ◐ | ◐ | ✓ | ◐ | 下拉框，只列最新 100 条 | **做** |
| 图片库：删、换一张、写描述 | ◐ 换一张没写清 | ✓ 换了链接不变 | ✗ 没有图片库 | ◐ 不能换 | ✓ 换了处处生效 | ✓ | 只能上传和看 | **做** |
| 在页面上直接改 | ✗ | ✗ | ✗ | ✓ 块编辑器 | ✗ | ✓ 只能改文字、图片、链接 | ✓ 文字、样式、图片、元素、导航 | 不动 |

## 核对之后，计划改了什么

1. **改字段类型，我们要说清楚自己的做法。** Directus 干脆不让改，Strapi 一改就清空。我们现有的规则更好：内容能跟着转的就转，转不了的就不改，并指出是哪条记录。页面上照这个意思用白话讲出来。
2. **权限做成选项是对的。** PocketBase 要人手打规则表达式，这正是"要学"的东西。我们给四行选择（谁能看、提交、改、删），AI 写的复杂规则原样留着，不让人在表单里碰。
3. **记录自己的历史提前做。** Strapi 收费，Webflow 和 PocketBase 没有，而我们每个版本本来就存着。把它放到记录页上花得少，又是别人没有的。
4. **多加一小项：导入表格时更新已有的。** Webflow 能按编号对上已有的条目。我们的导出本来就带编号，导入时认这个编号即可。原计划没有这项。
5. **存下来的列表就用现有的"界面"。** Directus 的书签就是这个东西。手动调好的排序、筛选、列，存下来和 AI 做的界面是同一种，不造第二套。
6. **图片库先做删、换、描述，不做文件夹。** 别家最被看重的是"换一张，用到的地方都跟着换"。文件夹几家都有，但我们先靠搜索，等文件多了再说。
7. **看板、日历、函数和定时任务的表单：仍然不做。** 看板日历只有 Directus 和表格类产品（NocoDB、Baserow）有，CMS 都没有；函数这些在我们这里本来就是说给对话听的。
8. **不做回收站。** WordPress 有回收站，但我们的删除本来就是一条草稿，发布前能撤，发布后有版本，已经够了。

另外两件没列进表里的：会员不能删（只能停用）不在这次范围内；Payload 的结构全在代码里，Webstudio 的内容只能在设计师放好的块里改，都不是我们要学的方向。

## 来源（官方文档）

- **Directus**：[数据模型](https://directus.com/docs/guides/data-model/collections)、[字段](https://directus.com/docs/guides/data-model/fields)、[关联](https://directus.com/docs/guides/data-model/relationships)、[权限](https://directus.com/docs/guides/auth/access-control)、[列表与布局](https://directus.com/docs/guides/content/layouts)、[筛选与书签](https://directus.com/docs/guides/content/explore)、[编辑与历史](https://directus.com/docs/guides/content/editor)、[导入导出](https://directus.com/docs/guides/content/import-export)、[文件](https://directus.com/docs/guides/files/manage)
- **Strapi 5**：[内容类型构建器](https://docs.strapi.io/cms/features/content-type-builder)、[内容管理](https://docs.strapi.io/cms/features/content-manager)、[权限](https://docs.strapi.io/cms/features/rbac)、[内容历史（付费）](https://docs.strapi.io/cms/features/content-history)、[媒体库](https://docs.strapi.io/cms/features/media-library)、[导入](https://docs.strapi.io/cms/data-management/import)
- **PocketBase**：[集合](https://pocketbase.io/docs/collections/)、[规则](https://pocketbase.io/docs/api-rules-and-filters/)、[文件](https://pocketbase.io/docs/files-handling/)、[常见问题（没有数据导入导出）](https://pocketbase.io/faq/)。它的文档几乎不讲后台界面，所以问号多。
- **WordPress**：[文章列表](https://wordpress.org/documentation/article/posts-screen/)、[修订版本](https://wordpress.org/documentation/article/revisions/)、[媒体库](https://wordpress.org/documentation/article/media-library-screen/)、[自定义字段](https://wordpress.org/documentation/article/assign-custom-fields/)、[角色](https://wordpress.org/documentation/article/roles-and-capabilities/)、[自定义内容类型要写代码](https://developer.wordpress.org/plugins/post-types/registering-custom-post-types/)
- **Wagtail**：[页面类型由开发者定](https://docs.wagtail.org/en/stable/topics/pages.html)、[权限](https://docs.wagtail.org/en/stable/topics/permissions.html)、[管理页面](https://guide.wagtail.org/en-latest/how-to-guides/manage-pages/)、[管理图片](https://guide.wagtail.org/en-latest/how-to-guides/manage-images/)
- **Webflow**：[内容编辑者能改什么](https://help.webflow.com/hc/en-us/articles/33961251014931-Edit-site-content-as-a-content-editor)、[旧编辑器停用](https://help.webflow.com/hc/en-us/articles/48412420902675-Legacy-Editor-deprecation-FAQ)、[集合](https://help.webflow.com/hc/en-us/articles/33961244391059-Manage-CMS-Collections)、[字段](https://help.webflow.com/hc/en-us/articles/33961390084499-Collection-fields)、[条目列表](https://help.webflow.com/hc/en-us/articles/33961289539347-Collection-items-overview)、[导入](https://help.webflow.com/hc/en-us/articles/33961290794771-How-do-I-import-content-into-the-Webflow-CMS)、[素材](https://help.webflow.com/hc/en-us/articles/33961269934227-Assets-panel)、[备份](https://help.webflow.com/hc/en-us/articles/33961244069395-Save-and-restore-backups)、[按集合分权限（企业版）](https://help.webflow.com/hc/en-us/articles/43696365862803-CMS-collection-specific-access)
- **Webstudio**：[编辑模式](https://docs.webstudio.is/university/foundations/modes)、[内容块](https://docs.webstudio.is/university/core-components/content-block)、[CMS](https://docs.webstudio.is/university/foundations/cms)
- **Payload、NocoDB、Baserow**（只在它们多做了一点的地方参考）：[Payload 导入导出](https://payloadcms.com/docs/plugins/import-export)、[Payload 存下来的列表](https://payloadcms.com/docs/query-presets/overview)、[NocoDB 视图](https://nocodb.com/docs/product/tables/views)、[Baserow 行历史](https://baserow.io/user-docs/row-change-history)
