# 免费代理渠道调研与后续接入清单

调研日期：2026-11-28。用途：IPProxyPool 后续选源、适配和验证排期；本轮仅调研及新增文档，未启用新来源、未注册账号、未消耗商业试用额度。

## 1. 结论与证据口径

优先推进两条线：公开列表优先 Litport、IPLocate、maximilianfeix、ProxyScrape，随后按新增有效节点贡献选择 Proxmint、Proxio、Thordata、Spys.me、ProxySpace；GimmeProxy 作为需确认调用配额的低频 API 观察项，Webshare 免费账号是已证实的持续额度候选。不要把几十个下载地址直接全部开启。

本报告覆盖 GitHub/原始文本/CDN、国内外公开 HTML/JSON/API、商业免费套餐和试用、抓取 API，以及自建出口的免费云资源边界。不存在可保证完整且长期有效的“全互联网免费渠道总表”；无法核验、陈旧、重复和不适配的候选也保留，供后续排除和复查。

证据分四层，不能互相替代：

1. **文档证据**：供应商或源作者自己声明的额度、协议、更新周期；不代表本账号已获批。
2. **下载证据**：列表地址返回成功，且响应可解析；不代表所列代理可连接。
3. **节点验证**：TCP、协议握手、转发、出口 IP、匿名度、HTTPS CONNECT、目标站可用性；本轮没有执行。
4. **生产证据**：特定部署网络下的持续成功率、寿命、净新增、流量与成本；本轮没有执行。

现有 6 个默认渠道不计作新增：Geonode、free-proxy-list.net、clarketm、OpenProxyList、monosans、relayglass。ProxyScrape 自己的 API 与其官方 GitHub 镜像是同一供应方；maximilianfeix 的两个仓库和网站也合并看待。

### 本轮保留的可检查证据

- [列表端点检查 JSON](free-proxy-endpoint-checks-2026-11-28.json)：43 个地址；请求时间为 2026-11-28 09:20:58—09:23:48 UTC。43 个均返回 HTTP 200，其中一个为空文件、一个读取到 2 MiB 上限后截断；均不能表述为“43 个有效代理源”。
- [GitHub 元数据 JSON](free-proxy-github-metadata-2026-11-28.json)：32 个仓库查询记录，含跨组来源、已有来源镜像、工具仓库及 404 候选。`pushed_at` 是仓库活动时间，不是节点最后验证时间。
- [源作者材料节选](free-proxy-primary-excerpts-2026-11-28.json)：数据许可、源关系和刷新说明。仓库 SPDX 标记不等于全部代理数据具有相同许可，更不等于可以转售代理服务。
- 网络检查使用本机会话的网络/系统代理设置；没有据此声称“中国大陆直连可访问”。失败只表示本次获取未成功，不等于网站永久失效。

下表的“建议间隔”是后续配置建议，除非明确标为发布者限制，否则不是供应商公布的硬配额。所有条数都是单次响应的格式记录数，不是存活数；IPv6、非公网地址等还会被项目过滤。

## 2. 建议接入顺序

| 顺序 | 候选 | 选择理由与必要条件 | 工作类型 |
| --- | --- | --- | --- |
| 1 | Litport | `live` 分支有明确的最新快照约定；数据单独以 CC0 发布；HTTP/SOCKS 分文件，另有 URI 格式 stable 子集 | 先接分协议 TXT；建议不快于 5 分钟 |
| 2 | IPLocate | HTTP/SOCKS 分文件，抓取与格式检查通过；混合文件含 `https://`，先避免混用 | 分协议 TXT；建议 30 分钟 |
| 3 | maximilianfeix | HTTP/SOCKS TXT 与 URI stable 子集；可先小规模比较作者筛选子集是否提升留存 | 分协议 TXT / URI；建议 60 分钟 |
| 4 | ProxyScrape 公共 API | 明确支持公开列表下载及过滤；有官方镜像可作替代入口；需要固定 API 参数契约 | URI / 专用 JSON；建议 10 分钟 |
| 5 | Proxmint | HTTP/SOCKS 文件可解析；数据 CC BY 4.0，保留署名；每 30 分钟复查是作者声明 | 分协议 TXT；建议 30 分钟 |
| 6 | Proxio | HTTP/SOCKS TXT，数据与代码许可分开；按 CC BY 4.0 保留来源 | 分协议 TXT；建议 20 分钟 |
| 7 | Thordata 公共仓库 | 列表较小，有质量筛选和历史元数据；明确聚合已有公开源，需要按净新增评价 | 分协议 TXT 优先；建议 6 小时 |
| 8 | Spys.one / Spys.me | 发布者提供带标志的 TXT，没必要依赖混淆 HTML；SOCKS 文件需显式 SOCKS5 | 小型带标志 TXT 适配器；建议 60 分钟 |
| 9 | ProxySpace | 无账号分协议 TXT，易接；明确不负责节点可用性检查，量大但可能重复 | 分协议 TXT；建议 20 分钟 |
| 10 | Webshare 免费账号 | 已证实 10 个代理、1 GB/月、无时间限制和无信用卡；须由账号持有人授权并确认使用范围 | 带凭据的供应商节点，独立额度/租户控制 |
| 观察 | Proxifly、HProxy | 本轮下载成功；先比较与上述来源的重合度，确认确有净新增再开 | URI / 分协议 TXT |

这是研究排期，不是已生效配置。公开列表项没有完成目标部署网络下的实际代理验证；Webshare 没有注册或领用。

## 3. GitHub、源作者原始列表和 CDN 候选

格式缩写：**裸地址**=`IPv4:port`；**URI**=`scheme://IPv4:port`；H=HTTP 正向代理，S4/S5=SOCKS4/5。优先选择协议明确的文件。表中条数取自保存的端点检查 JSON；未实际下载的协议文件不能据此声称验证通过。

| ID | 来源与官方入口 | 已核查结果 / 作者说明 | 后续处置 |
| --- | --- | --- | --- |
| G01 | [Proxifly](https://github.com/proxifly/free-proxy-list) | H URI 5,849 行，S5 URI 5,792 行；HTTPS 文件另有 888 个 `https://` URI。作者称每 5 分钟更新 | 可接 H/S4/S5 URI；当前解析器拒绝 `https://`。仓库 GPL-3.0，代码复用与数据使用分别审查 |
| G02 | [IPLocate](https://github.com/iplocate/free-proxy-list) | H 裸地址 782、S5 503；混合文件 1,450 行含 31 个 `https://`；作者称 30 分钟更新 | P1：协议分文件；仓库 MIT |
| G03 | [TheSpeedX](https://github.com/TheSpeedX/PROXY-List) | H 2,525、S5 2,186；仓库推送 11-28。README 仍引用旧名 `SOCKS-List` | P2：使用已验证的 `PROXY-List` 路径；缺少明确仓库许可证，保留原作者说明 |
| G04 | [hookzof](https://github.com/hookzof/socks5_list) | `proxy.txt` 裸地址 5,792；README 明示 SOCKS5 | P2：文件名虽为 proxy.txt，但完整 URL 的 socks5_list 包含 socks5，现有逻辑会识别为 S5；与 G01 S5 本次集合相同 |
| G05 | [mmpx12](https://github.com/mmpx12/proxy-list) | H 440、S5 279 个严格地址行，文件另有标头；作者称小时更新 | P2：只取对应协议文件；不要把 `tor-exit-nodes.txt` 当代理节点列表 |
| G06 | [vakhov](https://github.com/vakhov/fresh-proxy-list) | H 528 行，其中本机公网判定 524；S5 21 行；作者称 5—20 分钟更新 | P2：本次 H 公网集合完全被 G01 包含，先测净新增；仓库 MIT |
| G07 | [Thordata](https://github.com/Thordata/awesome-free-proxy-list) | H 77 行、`top-trusted.txt` 15 行；README 有历史和匿名度元数据；源表包括 TheSpeedX、monosans、clarketm、hookzof 等 | P1/P2：优先分协议；`top-trusted.txt` 是无协议裸地址，不能全部当 HTTP；作者的 trusted 不能替代本项目验证 |
| G08 | [HProxy](https://github.com/hproxy-com/free-proxy-list) | H 2,181、S5 477；无账号；仓库称每天多次更新，网站更频繁；聚合 100 多个公开源是作者声明 | P2：分协议 TXT；其 API JSON 非 Geonode 格式的保证；不是独立库存证明 |
| G09 | [KangProxy](https://github.com/officialputuid/KangProxy) | H 2,159 行中 2,158 严格地址；S5 697 行中 664 严格 IPv4 地址，其余不匹配本轮严格格式 | P2：须跳过非匹配行并分析原因，不把所有非匹配行都称垃圾；许可未确立 |
| G10 | [VPSLab](https://github.com/VPSLabCloud/VPSLab-Free-Proxy-List) | `http_elite.txt` 173、S5 437；作者称每 15 分钟更新 | P2：Elite 子集可作采集预筛，匿名度仍复检；仓库许可未知 |
| G11 | [maximilianfeix](https://github.com/maximilianfeix/free-proxy-list) | H 219 行；stable 71 行为 H/S4/S5 URI；[工具仓库](https://github.com/maximilianfeix/proxy-scraper) 指向同一数据 | P1：按协议/稳定子集比较；不要把站点、数据分支和两个仓库算成不同来源 |
| G12 | [Litport](https://github.com/litportnet/free-proxy-list) | `live` H 1,385、S5 363；stable 894 个 H/S4/S5 URI；main 为日快照，live 约 5 分钟；数据 CC0、代码 MIT | P1：使用 live 分支；作者要求轮询最多每 5 分钟一次并使用条件请求 |
| G13 | [Proxmint](https://github.com/proxmint/free-proxy-list) | H 550、S5 143；作者称每 30 分钟验证；CC BY 4.0 数据署名要求 | P1/P2：分协议 TXT，保留来源与署名 |
| G14 | [Proxio](https://github.com/proxio-io/proxy-list) | H 5,934、S5 846；作者称 20 分钟镜像、约 5 分钟节点测试；数据 CC BY 4.0，代码 MIT | P1/P2：分协议 TXT；署名链接指向 proxio.io |
| G15 | [Databay](https://github.com/databay-labs/free-proxy-list) | H 6,903 行，但 API 元数据最后推送为 2026-10-19 | HOLD：可下载但不能当持续刷新来源；仓库 MIT |
| G16 | [Zaeem20](https://github.com/Zaeem20/FREE_PROXIES_LIST) | H 82 行；最后推送 2026-11-14 | HOLD/低优先：先复查内容更新，不能仅因有文件就宣称实时 |
| G17 | [Dahono](https://github.com/Dahono-com/free-proxy-list) | S5 477；作者文档还有[公开 API](https://router.dahono.com/api/proxy/free?country=ID&protocol=socks5&format=txt&limit=100)，声明 30 请求/分钟；API 本轮未调用 | 去重后再评估：本轮 S5 地址集合与 G08 相同；不据此断言法律主体相同 |
| G18 | [FusionProxies](https://github.com/FusionProxies/free-proxy-list) | H 3,439 行；明确仅合并 5 个来源，不做节点测试；JSON 保留上游来源 | P2 聚合替代：用其来源元数据评估新增，不能把多个上游重复算供给 |
| G19 | [proxy-free](https://github.com/proxy-free/free-proxy-list) | H 636 行；仓库当日推送；无明确许可元数据 | P2/观察：先核查数据来源与使用约定 |
| G20 | [MADEVAL](https://github.com/MADEVAL/free-proxy-list) | `http.txt` 返回 200，但响应读取至 2,097,153 字节仍超项目 2 MiB 上限；未取得全量格式统计 | HOLD：不能只加 URL；需要供应方小文件/分页，不应为它全局放宽限制 |
| G21 | [GProxy](https://github.com/gproxynet/free-proxy-list) | `http.txt` 返回 200、0 字节；仓库有当日推送 | HOLD：空文件不入可用候选；仓库更新不代表列表有内容 |
| G22 | [jetkai](https://github.com/jetkai/proxy-list) | 最后推送 2023-04-15；仓库未标 archived | 排除当前供给；保留历史参考 |
| G23 | [ShiftyTR](https://github.com/ShiftyTR/Proxy-List) | 最后推送 2023-08-11 | 排除当前供给 |
| G24 | [MuRongPIG](https://github.com/MuRongPIG/Proxy-Master) | 最后推送 2025-08-20，GPL-3.0 | HOLD：待恢复持续更新后复查 |
| G25 | [proxy4parsing](https://github.com/proxy4parsing/proxy-list) | 最后推送 2024-04-27 | 排除当前供给；不采集仓库里用途不明的 keys 文件 |
| G26 | [Moleway 候选](https://github.com/Moleway/Free-Proxy-List) | GitHub REST 返回 404 | HOLD：名称/迁移路径未证实，不编造 raw 链接 |
| G27 | [GetFreeProxy / gfpcom](https://github.com/gfpcom/free-proxy-list) | README 指向 wiki 的 HTTP/SOCKS URI 文件，也混有 VMess/VLESS/SS/Trojan 等；更新说明同时出现 30 分钟与小时 | P3：只考虑 H/S4/S5 子集；体量声明非常大，未下载验证且可能超 2 MiB；不能整包导入 |

### 常用实际地址（仅收录已确认的路径）

```text
# 裸地址：对接现有 FREE_GITHUB_URLS；多个 URL 用逗号，保留原有默认 URL 后追加。
https://raw.githubusercontent.com/litportnet/free-proxy-list/live/proxies/http.txt
https://raw.githubusercontent.com/litportnet/free-proxy-list/live/proxies/socks5.txt
https://raw.githubusercontent.com/iplocate/free-proxy-list/main/protocols/http.txt
https://raw.githubusercontent.com/iplocate/free-proxy-list/main/protocols/socks5.txt
https://raw.githubusercontent.com/maximilianfeix/free-proxy-list/main/http.txt
https://raw.githubusercontent.com/maximilianfeix/free-proxy-list/main/socks5.txt
https://raw.githubusercontent.com/proxmint/free-proxy-list/main/proxies/http.txt
https://raw.githubusercontent.com/proxmint/free-proxy-list/main/proxies/socks5.txt
https://raw.githubusercontent.com/proxio-io/proxy-list/main/http.txt
https://raw.githubusercontent.com/proxio-io/proxy-list/main/socks5.txt
https://raw.githubusercontent.com/Thordata/awesome-free-proxy-list/main/proxies/http.txt
https://raw.githubusercontent.com/Thordata/awesome-free-proxy-list/main/proxies/socks5.txt
https://raw.githubusercontent.com/hproxy-com/free-proxy-list/main/http.txt
https://raw.githubusercontent.com/hproxy-com/free-proxy-list/main/socks5.txt
https://proxyspace.pro/http.txt
https://proxyspace.pro/socks5.txt

# URI：对接现有 FREE_URI_URLS；当前只接受 http/socks4/socks5 + IPv4 + 端口。
https://raw.githubusercontent.com/proxifly/free-proxy-list/main/proxies/protocols/http/data.txt
https://raw.githubusercontent.com/proxifly/free-proxy-list/main/proxies/protocols/socks5/data.txt
https://raw.githubusercontent.com/maximilianfeix/free-proxy-list/main/stable.txt
https://raw.githubusercontent.com/litportnet/free-proxy-list/live/proxies/stable.txt
https://raw.githubusercontent.com/ProxyScrape/free-proxy-list/main/proxies/protocols/http/data.txt
https://raw.githubusercontent.com/ProxyScrape/free-proxy-list/main/proxies/protocols/socks5/data.txt
```

上段不是可以整段执行的配置文件；部分路径由作者目录/README 确认，未全部逐条下载。正式验证状态逐项以端点 JSON 为准。相同数据的 raw、jsDelivr、GitHub Pages 只作容灾入口，不另计供应来源。

## 4. 国内外公开网站、API 与文本导出

| ID | 来源、入口 / 文档 | 当前证据与约束 | 后续接入判断 |
| --- | --- | --- | --- |
| W01 | [ProxyScrape 列表](https://proxyscrape.com/free-proxy-list)、[v4 API 文档](https://docs.proxyscrape.com/api-reference/public-api/get-proxy-list) | 免认证公开列表；H/S4/S5，HTTP 的 HTTPS 能力用 ssl 参数。实取协议 URI 1,430 行；Last-Modified 为 11-28。官网与 API 文档的 request 拼写不同 | P1；固定 `displayproxies` 或验证过的 `display_proxies` 契约，`limit` 最大 2,000、分页用 skip；GitHub 镜像归同一 W01 |
| W02 | [ProxySpace](https://proxyspace.pro/)、[`http.txt`](https://proxyspace.pro/http.txt)、[`socks5.txt`](https://proxyspace.pro/socks5.txt) | 裸地址分别 4,458 / 8,161 行；作者称聚合 21 源、20 分钟更新，明确不活检；无账号/key | P1/P2 发现源；HTTPS/S4 文件由官网确认但本次未分别下载；去重和强质检必需 |
| W03 | [Spys.one](https://spys.one/en/)、[HTTP TXT](https://spys.me/proxy.txt)、[SOCKS TXT](https://spys.me/socks.txt) | 两个文件各声明 400 条，含国家/匿名度/SSL 等列；11-28 更新，小时刷新；[robots](https://spys.me/robots.txt) 声明 Crawl-delay 10 | P1/P2 TXT；HTTP 文件可取首 token，但保留标志需适配。`socks.txt` 页脚明示 S5，不能靠 URL 猜协议 |
| W04 | [89ip](https://www.89ip.cn/)、[提取表单](https://www.89ip.cn/ti.html)、[实际 action](https://www.89ip.cn/tqdl.html?num=10) | 无登录获取到 10 个 IP:port，但响应为 HTML/广告脚本，非纯 TXT；列表有 11-28 时间；每行协议不明确 | P2：限定结果容器提取；协议需验证；速率/再分发规则未知 |
| W05 | [快代理 inha](https://www.kuaidaili.com/free/inha/)、[intr](https://www.kuaidaili.com/free/intr/)、[条款](https://www.kuaidaili.com/contract/) | 两个公开 HTML 路径有 11-28 验证时间；不能把 `/free/` 下私密/过期产品当公开实时列表；免费批量 API 未证实 | P2：特定公开页面及有界分页；重售/多租户用法需核实 |
| W06 | [IP3366](http://www.ip3366.net/free/)、[筛选](http://www.ip3366.net/free/?stype=1) | HTTP 页面成功，HTTPS TLS 失败；GB18030 解码；表格有类型和最近验证日期 11-28 | P2 条件项：明确接受来源 HTTP 传输时才接；不要关闭 TLS 校验强行抓 HTTPS |
| W07 | [站大爷国内](https://www.zdaye.com/free/)、[海外](https://www.zdaye.com/free_haiwai/)、[免费 API 文档](https://www.zdaye.com/doc/api/FreeProxy_get) | 公开 HTML 有 11-28 行，H/HTTPS/S4/S5；API 申请页要求登录，API host 在文档中被掩码；参数 app_id/api 描述不一致 | P2 HTML；API HOLD。文档写单次最多 100 条、建议间隔 10s、最低 1s，但无完整匿名可调用端点 |
| W08 | [ProxyDB](https://proxydb.net/) | HTML 表格含 H/HTTPS/S5 与 offset 分页；最近检查约 1 小时—1 天；extractor 是粘贴提取工具 | P2：表格适配；未找到第一方列表 API；自动化授权/配额未知 |
| W09 | [FreeProxy.world](https://www.freeproxy.world/) | HTML 与协议/国家/页码筛选可读，H/HTTPS/S4/S5；相对检查时间 0 minutes | P2：相对时间为发布者声明，不等于独立探活；抓取和再利用规则未知 |
| W10 | [ProxyNova](https://www.proxynova.com/proxy-server-list/)、[robots](https://www.proxynova.com/robots.txt) | 页面更新到 11-28，但 IP 由脚本组合；robots 对多个自动化客户端及 API/下载路径有限制 | DEFER：先取得允许的导出方式；不以解混淆绕过访问规则 |
| W11 | [HideMy.name → hide.mn](https://hide.mn/en/proxy-list/) | 免费看表，导出需付费授权码，API 要联系支持；H/HTTPS/S4/S5 | DEFER 免费自动采集；公开浏览不代表免费批量导出 |
| W12 | [小幻](https://ip.ihuan.me/)、[提取表单](https://ip.ihuan.me/ti.html) | 可访问，但 18 条展示记录最后检查均为“3年前”；明确请爬虫减速；表单有用途未明的 key | HOLD 陈旧；未提交提取表单，不声称有免 key API |
| W13 | [docip](https://www.docip.net/)、[候选页面](https://www.docip.net/free/) | 页面/候选 JSON 路径 TLS/EOF 或 HTTP 502；没有可读官方文档确认 schema | HOLD；`data/free.json` 只是未证实的历史候选路径，不能当可用接口 |
| W14 | [OpenProxy.space](https://openproxy.space/) | 主页及列表路由本次返回 521 | HOLD；格式、免费导出与 API 路径未核实 |
| W15 | [Proxy-List.download](https://www.proxy-list.download/) | 主页和历史 `/api/v1/get?type=...` 四协议候选都返回 502 | HOLD；不能按历史印象保证 API 仍可用 |
| W16 | [jiangxianli](https://github.com/jiangxianli/ProxyIpLib)、[文档 list API](https://ip.jiangxianli.com/api/proxy_ips?page=1) | README 规定个人学习、过量会封 IP；嵌套 JSON；实站超时/证书主机名不匹配；仓库最后推送 2021 | HOLD；不可关闭证书验证；与快代理是两个来源 |
| W17 | [fate0](https://github.com/fate0/proxylist)、[raw](https://raw.githubusercontent.com/fate0/proxylist/master/proxy.list) | NDJSON 快照可下载；仓库已归档，原 feed 不可用；仓库 pushed_at 2023 也不能证明数据更新到 2023 | 排除当前供给，仅留解析/历史参考 |
| W18 | [VPN Gate](https://www.vpngate.net/en/)、[公共 CSV](https://www.vpngate.net/api/iphone/) | CSV 获取成功，内容是 VPN 服务器/OpenVPN 配置，不是现成 HTTP/SOCKS 节点 | 独立 VPN 方案，不能直接入当前免费代理池 |
| W19 | [PubProxy](https://pubproxy.com/) | 本次网页读取 socket closed，未取得当前有效官方 API 契约 | HOLD：不依据旧博客写入可用清单 |
| W20 | [ProxyScan](https://www.proxyscan.io/) | 当前请求跳转到 whoer.io 的 IP 信息页面，没有取得历史代理下载契约 | HOLD：不能继续把旧域名当免费列表服务 |
| W21 | [free-proxy.cz](http://free-proxy.cz/en/) | 本轮工具升级至 HTTPS 后返回 403，未独立确认原 HTTP 列表和现行用法 | HOLD：访问权限及页面协议标记需再查 |
| W22 | [Proxy-list.org](https://proxy-list.org/english/) | 可读页面声称 140 个免费样本，列表内地址在提取视图中未完整显示；个人下载链接/会员产品另列 | P3：免费样本与付费导出分开；未验证可直接调用的匿名下载 API |
| W23 | [66ip 历史入口](https://www.66ip.cn/) | HTTPS socket/TLS EOF，HTTP 主页 403；本次未获取可读主页，没有继续猜测历史 API 路径 | HOLD：免费列表、协议和刷新状态均未核实，不据此认定停运 |
| W24 | [开心代理历史入口](https://www.kxdaili.com/) | HTTPS socket/TLS EOF，HTTP 主页 403；没有取得当前可读免费列表 | HOLD：访问受限，待复核；不将旧端点经验作为当前证据 |
| W25 | [IP海](https://www.iphai.com/)、[主页链接的线路表](http://ip.iphai.cn/ip.php) | 主页及线路表返回 200；主页称新用户实名认证后送 1 小时试用；列表协议为 PPTP/L2TP/OPENtcpudp/IPSec/SSTP，未证实 H/SOCKS；部分中文解码有乱码 | 排除标准代理源：当前证据指向账号/实名试用的 VPN 类线路；公开线路表不等于免费连接权益 |
| W26 | [蝶鸟历史入口](https://www.dieniao.com/) | HTTPS socket/TLS 握手超时，HTTP 超时；未取得可读产品页 | HOLD：免费量、协议、账号条件均未核实；超时不等于永久关闭 |
| W27 | [FreeProxyList.org](https://freeproxylist.org/) | 重定向至 `/en/free-proxy-list.htm` 返回 200；页面称 60 秒刷新、180 个免费样本（显示 IP 被掩码），且对免费名单/IP 下载有 CAPTCHA unlock 与 10 分钟有效链接；HTTP 页/下载描述明确，SOCKS 仅见一般性提及 | P3：人工获取入口，不能认定 SOCKS 免费样本及匿名稳定 API 已验证；不绕 CAPTCHA，不当无人值守源 |
| W28 | [GimmeProxy](https://gimmeproxy.com/)、[JSON API](https://gimmeproxy.com/api/getProxy?get=true&protocol=http) | API 返回单个代理 JSON 对象，有 ip/port/protocol/curl/ipPort/country/verifiedSecondsAgo 字段；最终首页复核列出 **每 IP 每天 50 次**、免账号/key；前轮文档阅读另记录 240 次/日，保留材料冲突，未验证服务端实际 quota。付费 key 可提升限制 | P2 专用 API adapter：单次取一个节点，低频补充；接入前确认 50/IP/天与 240/天的材料冲突，预算调用并监控配额 |
| W29 | [ProxyNest 文档候选](https://proxynest.net/free-proxy-list)、[候选 API](https://proxynest.net/api/proxies?limit=1) | 有免 key 列表/API 说法和 HTTP/SOCKS 协议字段，但本次 TLS 证书链本地验证失败；不禁用验证重试，实际 schema/可用性未独立核实 | HOLD：文档与 API 路由待官方来源确认；不要写成已证实匿名、可稳定抓取的节点量 |
| W30 | [Scrappey 代理列表候选](https://scrappey.com/proxy-list)、[文档候选](https://docs.scrappey.com/advanced/proxy-list) | 本轮直接请求候选页面及文档路由均返回 404，未取得可复核的公开列表契约 | HOLD：免费公开列表和稳定授权契约当前无法确认；不自动轮询、不绕 CAPTCHA |

公开网页的条款或数值限速未找到时，一律记为未知，不解读成无限调用或允许商业再分发。Spys 的 10 秒只是请求间最低礼貌间隔信息；建议按小时刷新，并不是每 10 秒持续抓取。

## 5. 商业免费额度、免付费试用与不符合项

以下包含账号代理产品、免费试用及独立抓取 API，默认需要账号持有人主动申请。额度在各产品间是否共享、重置时间和到期行为必须在正式接入时再确认。没有执行注册、绑卡、支付、KYC、领取或节点连通测试。

| ID | 平台 / 第一方证据 | 能证实的免费条件 | 接入判断 |
| --- | --- | --- | --- |
| C01 | [Webshare 免费产品页](https://www.webshare.io/free-proxy)、[价格页](https://www.webshare.io/pricing) | 10 个代理、1 GB/月，无时间限制，不要求信用卡；H/S5；需注册 | 最优先的持续免费账号候选；普通账号不得默认向外部客户共享/再售 |
| C02 | [ProxyScrape Premium trial](https://proxyscrape.com/premium-free-trial) | 7 天、100 个共享静态机房 IPv4、总 10 GB、10 并发、1 个授权 IP、H/S5；无需卡 | 有界评估，不计作每月免费供给；静态列表不会自动换掉被封 IP |
| C03 | [Oxylabs 产品页](https://oxylabs.io/products/free-proxies)、[价格页](https://oxylabs.io/pricing)、[官方仓库](https://github.com/oxylabs/free-proxy-list) | 当前产品页写一次性 $5 credit、无需卡；价格页有最高约 1 GB 住宅代理示例。官方仓库却仍写 5 US IP、5 GB/月、20 并发；[旧文档](https://developers.oxylabs.io/proxies/datacenter-proxies/free-datacenter-ips) 已显示 Page Not Found | **冲突保留**：确认 $5 一次性 credit；5 GB/月套餐待控制台/官方支持确认，不能据此保证持续免费。KYC 时点也待确认 |
| C04 | [Decodo trial](https://decodo.com/proxies/free-trial)、[计费 FAQ](https://decodo.com/FAQ/billing/do-you-offer-a-free-trial) | 新用户 100 MB / 3 天；要卡，页面提到 $1 验证；不取消会自动转所选付费计划；专属 ISP/机房不在该试用内 | H/S5 产品评估候选；必须显式启用，记录到期/取消；不是零支付信息试用 |
| C05 | [Bright Data 住宅代理](https://brightdata.com/proxy-types/residential-proxies)、[web-proxy](https://brightdata.com/solutions/web-proxy) | 需 verified customer/KYC；试用流量不计费，但未证实统一 GB/天数。通用页有无卡 CTA，不能保证全部产品适用 | C 类：商务审核后才能确定额度；不要套用历史“7天/5GB” |
| C06 | [IPRoyal 试用](https://iproyal.com/other-proxies/trial-proxies/)、[住宅产品](https://iproyal.com/residential-proxies/) | 公司代表可联系销售申请各类代理试用，需公司信息核验；无统一 IP/GB/天数 | C 类企业评估；其[透明度文章](https://iproyal.com/blog/proxy-industry-transparency/) 明确不接收 reseller clients |
| C07 | [Rayobyte 价格](https://rayobyte.com/pricing)、[住宅产品](https://rayobyte.com/products/residential-proxies/) | 自助产品称提供免费试用且无需卡，具体代理 GB/时长未明确；住宅 H/HTTPS 默认，S5/UDP/HTTP3 需审批 | B 类额度待确认；5,000 抓取 API 请求、48 browser 小时不是代理 GB；无年份促销不计基线 |
| C08 | [PacketStream 首页](https://packetstream.io/)、[价格页](https://packetstream.io/pricing/) | 支持审核试用充值申请，批准及金额酌情；常规套餐需付费，无持续免费额度证据 | C 类；有 H/HTTPS/S5。reseller 起充 $500 是另一个付费安排 |
| C09 | [ProxyEmpire 关于页](https://proxyempire.io/about-us/)、[quick start](https://proxyempire.io/docs/quick-start/) | 公司大规模测试可询问销售免费 trial，额度不保证。标准试用实际为 $1.97，100 MB 住宅+50 MB 移动 | 免费商务申请与付费试用分开；不能把付费试用条件移植到免费申请 |
| C10 | [SOAX pricing](https://soax.com/pricing)、[support](https://soax.com/support) | 明确无免费试用；Sandbox 无订阅费但不送 credit，使用需购买 | 排除零成本代理容量；legacy $1.99 方案即使存在也不是免费 |
| C11 | [NetNut](https://netnut.io/)、[价格](https://netnut.io/pricing) | 本次主要入口返回异常/不可用内容，未获取可证实的官方免费量 | HOLD；不能根据旧测评写“7天免费” |
| C12 | [Infatica shared](https://infatica.io/shared-proxies/) | 试用为 $4，1 GB 或 7 天先到先止；“risk-free”不等于免费 | 排除零成本；[reseller 项目](https://infatica.io/reselling-proxies/) 也不自动授权普通试用转售 |
| C13 | [Storm Proxies 测试说明](https://stormproxies.com/guides/how-to-test-proxies-before-buying.html) | 明确无免费试用；首单最小套餐有受限 24h 退款窗口；H，不支持 SOCKS | 排除：退款保证不计免费供给 |
| C14 | [Pawns 条款](https://pawns.app/terms-of-use/)、[官方说明](https://pawns.app/llm-info/) | 带宽贡献奖励不是消费代理权益；官方页面对 2026 是否继续带宽共享表述不一致 | 排除消费者代理接入；不能把贡献奖励当免费代理流量 |
| C15 | [Nimble pricing](https://www.nimbleway.com/pricing) | 5,000 次请求/月、无需卡；覆盖的是 API | 单列 API 备选；没有证据证明送等价 HTTP/SOCKS 通用流量 |
| C16 | [Evomi](https://evomi.com/)、[试用说明](https://evomi.com/free-trial) | 声称每种代理产品可开始免费试用，H/HTTPS/S5 共用 endpoint；没有可核实的免费流量/时长；是否必须绑卡未说明，试用期不取消可能按所选方案转付费 | B 类额度/到期待确认；不能填写为已证实 50 MB、1 天或永久免费 |
| C17 | [Thordata](https://thordata.com/) | 住宅代理区域写 3-day trial、no credit card；流量未核实；主页给出 HTTP 代理示例，SOCKS 未从已读材料核实；尝试的 /free-trial 路径 404 | B 类 3 天无卡试用候选；与 G07 公共列表是两种不同接入形态，不能合并额度 |
| C18 | [DataImpulse](https://dataimpulse.com/) | 主页是 $5 introductory purchase，H(S)/S5；尝试的 /free-trial/ 404，没有证实免费量/时长 | D 类：本轮未证实免费权益；不据此断言不存在销售审批试用 |
| C19 | [ProxyJet .io](https://proxyjet.io/)、[.com 历史候选](https://proxyjet.com/) | .io 未取得可读产品/试用材料，.com 跳到域名交易页；没有核实标准代理权益 | HOLD：官方产品状态、免费量、时长与协议均未核实，不推断公司法律状态 |
| C20 | [ScrapingBee pricing](https://www.scrapingbee.com/pricing/)、[trial FAQ](https://help.scrapingbee.com/en/article/do-you-offer-larger-trial-plans-1t3zlg2/) | 注册赠 1,000 credits、无需卡；未证实永久免费按月补充 | 独立网页抓取 API，不能写为免费代理 GB |
| C21 | [Scrape.do pricing](https://scrape.do/pricing/)、[文档](https://scrape.do/documentation/) | 1,000 successful API credits/月、5 并发、无需卡；功能可有倍数扣费 | 有 proxy mode，仍按 API credit 算，不当裸节点 |
| C22 | [ZenRows pricing](https://www.zenrows.com/pricing) | Free API 5,000 credits/月、5 并发、无卡，不包含 standalone Residential Proxies；agent storefront 的另 5,000 是一次性 | API 不是每月代理 GB，区分 agent storefront |
| C23 | [ScrapingAnt pricing 候选](https://scrapingant.com/pricing) | 当前候选路径 404；新入口、免费 credits 与标准代理能力未核实 | HOLD，不套用历史免费额度 |

### 明确的共享/再售限制

- [Webshare restricted activities](https://help.webshare.io/en/articles/9987853-restricted-activities-with-webshare-proxies)：复制/转售/再分发服务需书面同意。
- [ProxyScrape terms](https://proxyscrape.com/terms-and-conditions)：机房套餐拆分供独立外部客户、SaaS/多租户共享须事先书面许可，不能将内部组织使用直接等同外售。
- [Bright Data AUP](https://brightdata.com/acceptable-use-policy)：代理转售要求事先书面许可。
- 其他厂商未找到明确授权时，记为未确认；“支持集成到程序”只证明技术接口，不证明允许向本项目其他租户转供。

这部分用于接入资格记录，不是法律意见，也不将公开 IP 列表的数据许可解释成端点运营者授权。

## 6. 可免费调用的抓取服务：独立能力适配

这类服务按页面、credit 或浏览器资源计量，即使内部使用代理，也不等于交付可自由复用的代理节点。带 proxy port 的抓取 API 仍需单独验证 TLS 行为、请求方法、内容限制、超时、计费和租户授权。

| 平台 / 官方证据 | 可证实的免费权益 | 是否适合当前节点池 |
| --- | --- | --- |
| [ScraperAPI pricing](https://www.scraperapi.com/pricing/) | 7 天 5,000 credits、无需卡；FAQ 另写 free plan 1,000 credits/5 并发，但本次不根据付费订阅 reset 描述推定免费额度月月重置 | 有 [proxy port](https://docs.scraperapi.com/synchronous-apis/proxy-port-method.md)；示例默认关闭 TLS 校验，但同页也提供信任其专用 CA 来保留验证的方案。优先独立 REST adapter；若评估 proxy port，应隔离该 CA 信任范围，不修改项目全局 TLS 校验 |
| ScrapingBee（C20） | 见第 5 节：注册赠 1,000 credits；未证实按月补充 | 独立抓取 API |
| Scrape.do（C21） | 见第 5 节：1,000 successful API credits/月 | proxy mode 仍需专用适配和 credit 预算 |
| ZenRows（C22） | 见第 5 节：5,000 API credits/月 | 免费计划不含独立住宅代理 |
| [ScrapingAnt 候选入口](https://scrapingant.com/pricing) | 本次该路径 404，没有据此核实新入口和当前免费额度 | HOLD，不能套用历史套餐数据 |
| Nimble | 见 C15 | 独立 API 候选 |


## 7. 其他平台与免费自建出口的边界

| 平台 | 第一方证据及现状 | 后续结论 |
| --- | --- | --- |
| [Oracle Cloud Free](https://www.oracle.com/cloud/free/) | 明确 Always Free compute，加新用户 $300/30天；需真实身份/支付信息，资源受容量限制；闲置账号可能回收 | 可另行评估在自己实例上部署鉴权代理，成本还需核对公网 IP、出站流量和配额；不是现成住宅代理库存 |
| [Google Cloud Free](https://cloud.google.com/free/docs/free-cloud-features) | 新用户 $300/90天，需有效支付方式；也有分产品月度免费量，免费试用结束未升级则停止资源 | BYO 私有出口评估；不保证公网 IPv4 和出口带宽免费；不能把信用额算成每月代理 GB |
| [Cloudflare Workers limits](https://developers.cloudflare.com/workers/platform/limits/) | Free 100,000 请求/日、10ms CPU 等约束 | 只作为自有应用的有鉴权 HTTP adapter 方向；没有据此认定可运营任意通用代理、固定独立 IP 或 SOCKS 服务 |
| [Hugging Face：Litport observations](https://huggingface.co/datasets/litportnet/free-proxy-observations/blob/main/README.md) | 源作者明确是 2026-09-15 的固定历史快照，1,519 条观察记录、CC0，不是实时 feed；指向 G12 同一上游 | 仅用于离线字段/历史研究，不计新增实时供给 |
| [Hugging Face：Taventix snapshots](https://huggingface.co/datasets/Taventix/proxy-scraper-snapshots) | 数据集展示 HTTP/SOCKS Parquet 快照；最终复核时 viewer 的 snapshot_date 范围为 2026-09-27—2026-11-28。未下载文件验证，也未证实与 G11 的作者关联 | 历史/离线分析候选；实时 feed 契约未核实，不能把跨日累计行数当当前节点数 |
| Gitee / GitLab / Kaggle 上的代理清单或镜像 | 进行了有界平台搜索，本轮未验证新的独立实时 feed；搜索结果和聚合工具的旧源表只作发现线索，不能证明当前来源可用 | 追溯源作者、更新时间和许可；托管平台不同不证明库存独立，暂不造平台专用抓取器 |
| Telegram / Discord / 临时订阅链接 | 本轮没有把无稳定所有者、无公开契约的频道消息作为可维护 API；MTProto/VLESS/SS/Trojan 也不是现有 H/SOCKS 输入 | 有明确公开源作者、稳定标准协议链接时再评估；不收集泄露凭据或受限订阅 |
| GitHub Actions / Colab / 交互计算环境 | 未取得其适合作持续代理供给的产品保证或用法授权 | 不列入推荐代理供给；CI 抓取公开列表与使用 CI 作为常驻代理是不同用途 |

自建出口若需要写代码或部署，须另开任务完成资源计费核查、最小权限、防开放代理、目标访问控制和健康检查。本轮没有部署任何云资源。

## 8. 与项目当前实现的适配点

| 当前实现证据 | 对新渠道的实际影响 |
| --- | --- |
| `gateway/src/free_pool/sources.rs` 的 `GitHubSource::parse_with` 接受首个空白分隔 token 的 IPv4:port | 不局限 GitHub 域名，ProxySpace 等普通 TXT 也可复用；Spys HTTP 首 token 可取，但其国家/匿名度会丢失 |
| `worker.rs::build_sources` 按完整 URL 含 socks5/socks4 猜默认协议，否则 HTTP | hookzof 的路径含 `socks5_list`，会被识别为 S5；`spys.me/socks.txt` 和无协议 trusted 裸地址不能不加区分地配置，建议后续补显式协议元数据 |
| `UriSource::parse_line` 只接受 http/socks4/socks5，不接受 https、凭据、IPv6、主机名 | Proxifly H/SOCKS 可用，混合包的 HTTPS 行会被跳过；商业账号网关不是该公开 URI 入口支持的形态 |
| `ApiSource::parse` 固定读取 `data` 数组，记录字段 ip/port/protocols/country | 任意 JSON API 不会因为能下载就兼容；ProxyScrape/jiangxianli/HProxy 等逐个比较 schema；不能简单填 FREE_API_URLS |
| `HtmlSource::extract` 为通用字节扫描，协议窗口有限 | 不足以准确支持广告、脚本混淆、跨行协议和 GB18030；国内站优先专用表格适配并使用 fixture |
| `verify.rs::egress_of` 与 FullChecker 把 Http/Https 都按 HTTP 正向代理连接 | “支持访问 HTTPS/CONNECT”与“TLS 到代理服务器”必须分开记录；不要把供应方 HTTPS 标签机械转成 `https://` 连接 |
| `mod.rs::MAX_SOURCE_BODY_BYTES` 为 2 MiB；`is_routable_ip` 当前只处理 IPv4 | MADEVAL 全量当前会拒绝；不应为大清单放宽全局限制。IPv6 来源需单独能力评估 |
| `main.rs` 默认 FREE_ENABLED=0、600s采集、最大2,000节点、intake factor=2 | 采集开关和质量约束继续保留。当前是全源统一 tick，没有按来源刷新周期独立调度 |
| `registry.rs::cap_intake` 按源轮询；`fetch_all` 按 IP/port/协议去重，而最终 Registry 键为 IP:port | 大量重复源既耗抓取/验证资源，也改变 intake 竞争；来源别名和跨协议留存行为须在扩源时实测 |
| `model.rs` 已有 username/password，但 RawNode 没有商业账号认证和额度字段 | Webshare 等宜走带认证的供应商导入/注册通道，不能将密钥塞进公开采集 URL、日志或本清单 |

### 推荐的后续任务与验收

1. **第一批 4 家公开源**：Litport、IPLocate、maximilianfeix、ProxyScrape；每家只接少量协议文件。保留旧源优先级，不覆盖掉原默认列表。
2. **元数据最小补强**：稳定来源 ID、publisher/alias、显式协议、格式、建议间隔、账户/公开属性、验证时间；先不引入庞大插件框架。
3. **契约测试**：真实脱敏 fixture，覆盖 HTML 错误页返回 200、空列表、标头、无效端口、私网、IPv6、混合协议、超限、304、分页与 schema 变更。
4. **对照运行**：在计划部署的网络中，至少跨多个刷新周期比较抓取成功率、raw 数、协议识别率、转发通过数、匿名度、存活时间、相对原池的净新增、每个新增可用节点的验证成本。时间窗建议 24—72h，属于建议而非本轮已做。
5. **账号免费源**：先由账号持有人确认免费套餐、额度和是否允许项目使用范围，再实现凭据引用、quota/reset/expiry/concurrency、停用阈值；试用到期自动停，不自动升级。
6. **退出机制**：连续失败熔断；高重复、无净新增、陈旧、收费化或规则变化的来源可单独禁用；记录原因，避免反复重试已排除来源。

## 9. 本轮关键发现与复查事项

- 当前 URI 采集能力已存在；旧注释中“Proxifly / ProxyScrape v4 因 URI 格式不兼容而落选”不能作为今天的直接排除理由。但 `https://` 依旧需要单独处理。
- 初始 30 文件批次中，Proxifly S5 与 hookzof 的 5,792 地址集合完全相同；HProxy S5 与 Dahono 的 477 地址集合完全相同。该结论只覆盖当时快照，忽略协议比较，不证明数据复制方向、商业关联或永久相同。
- Thordata 的上游源表包括项目已经使用的 monosans/clarketm；ProxySpace 和 Fusion 明确聚合上游；仓库数量无法等同独立库存。
- GProxy 当日仓库有活动但列表为空；Databay 返回大量格式正确内容但最后推送早于调研一月；MADEVAL HTTP 200 但超限。它们分别说明“仓库新”“可下载”“HTTP成功”都不足以判定可接入。
- Oxylabs 两处官方材料对持续月度免费套餐与一次性 credit 的表述冲突已原样保留，不能相加或选择更大者当保证。
- 供应商营销页的刷新、匿名度、存活和数量为供应商声明，入池仍使用项目自己的验证标准。
- GimmeProxy API 实际返回单个代理 JSON 对象，字段含协议、地址和最近验证秒数；最终首页复核写每 IP 50 次/天、免费免账号/key，但前轮文档阅读记录 240 次/日。保留两种说法，接入前确认；本轮未执行节点测试。

后续首次实施前，应复查所选来源页面和套餐条件；本报告日期之后可能发生变化。机器清单与正文有差异时，以明确时间戳的原始证据和最新第一方契约核对，不通过猜测补字段。

## 10. 供后续接入使用的候选目录

[候选目录 JSON](free-proxy-candidates-2026-11-28.json) 按本报告 G/W/C 表生成，共 **80 条评估记录**：仓库/源作者 feed 27 条、公开站点/历史 feed 30 条、账号产品/试用与 API 23 条。它们包含待核实、陈旧、重复、排除及不适配项，**不等于 80 家独立、免费、可用的供应商**。

全部记录设置 `enabled: false`，保存官方证据 URL、调研日期、证据摘要、适配建议和报告行号；没有创建网关实际配置或导入任何节点。第 6 节交叉引用目录中的部分抓取 API；ScraperAPI、云资源和历史数据集的补充项未另计入该目录。

ProxyScrape v4 已由官方文档确认的参数拼写为 `request=displayproxies`，一个待后续契约回归的完整入口如下：

```text
https://api.proxyscrape.com/v4/free-proxy-list/get?request=displayproxies&proxy_format=protocolipport&format=text
```

官方网页示例另用 `display_proxies`，本轮两个拼写均取得代理形态响应；后续固定一个文档契约并保存 fixture，不能让 HTML 或错误体静默变成零节点。
