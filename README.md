# PrefixDDNS

PrefixDDNS 是一个基于 Rust 的工具，旨在监听 Linux 接口上的 IPv6 前缀变化，并自动触发自定义 Webhook。它特别适用于具有动态 IPv6 前缀的环境（例如家庭宽带 ISP），允许您在前缀发生变化时更新 DNS 记录（如 Cloudflare）或防火墙规则。

## 核心运行逻辑

### 地址选择与启动

程序先订阅 Linux Netlink 的接口和 IPv6 地址通知，再读取当前接口和地址列表。新增、删除、接口改名或地址状态变化都会触发重新选择。程序会合并积压的通知，监听器重连后也会重新扫描。

- 可用 `-i eth0` 按名称限制监听接口。指定接口暂时不存在时，程序会等待该名称出现。拨号重连或网卡重建后，即使接口索引改变，也会继续监听同名接口。
- 程序忽略未指定、回环、组播、链路本地、正在检测地址冲突、检测失败和已弃用的地址。
- 所有任务共用一个选中的 /64。相较于唯一本地地址（ULA），程序优先使用其他合格地址。优先级相同时尽量保留当前接口。该接口新出现的 /64 优先，其次保留当前 /64。其余并列情况按接口索引和地址数值从小到大选择。已有地址续期或同一前缀下新增临时地址不会反复触发任务。
- `run_on_startup` 默认为 `false`，首次扫描只建立基线。设为 `true` 时，对选中前缀执行一次已启用的任务。若启动时没有可用地址，第一次获得可用地址就会触发更新。

### 任务执行和重试

程序将选中地址的高 64 位与任务后缀的低 64 位拼接。例如，检测到 `2001:db8:1:1::abc`，后缀为 `::1`，则结果是 `2001:db8:1:1::1`。

- 不同任务可以并行。同一任务按 ID 串行发送请求，执行期间的多次自动更新只保留最新目标。手动触发也会等待同一任务正在进行的请求完成。
- 选中前缀变化时执行已启用的任务。保存配置后，新增、重新启用或修改了后缀、URL、方法、请求头、正文的已启用任务会同步当前地址。仅改日志上限、任务名或手动触发开关不会重发。
- 可选字段 `retry_on_failure` 控制自动更新的重试。省略时 GET、PUT 默认开启，POST、PATCH 默认关闭。仅为可安全重复的请求开启重试。手动触发和测试只发送一次。
- 连接超时为 5 秒，请求总超时为 20 秒。对网络错误、超时、HTTP 408、429 和 5xx，开启重试的任务从 2 秒开始指数退避，最长间隔 5 分钟。目标变更会取代旧重试。禁用、删除任务或失去可用地址会停止后续自动发送，已发出的请求无法撤回。
- 同一 /64 内换地址时，待重试任务的 `{{original_ip}}` 会更新，退避计时保持不变。若手动触发已成功发送与待重试任务相同的请求，程序会跳过这次重试。自动请求保留 `{{input_ip}}` 原文，使用该变量时手动补发不会抵消自动重试。
- 重试状态保存在内存中。需要重启后主动同步时，请开启 `run_on_startup`。

## 前后端交互逻辑 (Frontend-Backend Interaction)

PrefixDDNS 内置了一个 Web 服务器（基于 Axum），用于提供管理界面和 API 接口。

首页显示当前网卡、IPv6 地址和可复制的 /64 前缀。地址图中每组竖线代表 16 位，长线为 1，短线为 0。任务列表只展示 Webhook 的请求方法和目标主机，点击任务可编辑完整配置。在「新增任务」中可以选择内置模板，在「设置」中可以调整日志上限和启动行为。

点击「完成」或「添加」后，更改暂存在当前页面。点击顶部「保存更改」才会写入磁盘。恢复原值后，按钮会回到灰色。若其他页面已保存新版配置，当前页会保留草稿并提示冲突。重新加载前请先记下需要保留的改动。暂停、筛选或清空日志仅影响当前页面的显示。

- **默认端口**: `3000`
- **前端文件目录**: `static/` (编译时嵌入二进制，开发时从磁盘读取)

如果你希望开发自己的前端，请参考以下协议。

### 1. 静态资源 (Static Assets)

后端会将 `static/` 目录下的文件映射到根路径：

- `http://localhost:3000/` -> `static/index.html`
- `http://localhost:3000/css/style.css` -> `static/css/style.css`
- `http://localhost:3000/js/app.js` -> `static/js/app.js`
- `http://localhost:3000/logo.svg` -> `static/logo.svg`

### 2. API 接口 (API Endpoints)

配置读取、手动触发和测试预览返回 JSON。保存配置和真实测试的响应为文本，请根据 HTTP 状态码判断是否成功。

#### 获取配置 (Get Configuration)

- **URL**: `GET /api/config`
- **描述**: 获取当前应用的完整配置。响应头 `ETag` 包含当前配置版本。
- **响应示例**:
  ```json
  {
    "log_limit": 100,
    "run_on_startup": false,
    "tasks": [
      {
        "id": "task-uuid",
        "name": "Cloudflare NAS",
        "suffix": "::1",
        "webhook_url": "https://api.cloudflare.com/...",
        "webhook_method": "PUT",
        "webhook_headers": {
          "Authorization": "Bearer token",
          "Content-Type": "application/json"
        },
        "webhook_body": "{\"content\": \"{{combined_ip}}\", ...}",
        "enabled": true,
        "retry_on_failure": true,
        "allow_api_trigger": true
      }
    ]
  }
  ```

#### 更新配置 (Update Configuration)

- **URL**: `POST /api/config`
- **描述**: 更新配置并保存到磁盘 (`config.json`)。
- 为避免**并发编辑**时覆盖其他页面的修改，请将读取配置时收到的 `ETag` 原样放入请求头 `If-Match`。保存成功后，响应头会返回新的 `ETag`。版本已过期时返回 HTTP 412，磁盘和运行配置均保持不变。为兼容旧客户端，未传 `If-Match` 的请求仍允许无条件保存。
- **请求体**: 发送完整的配置对象（同 GET 响应结构）。任务的 `id` 和 `name` 各自必须非空且唯一，`suffix` 必须是可解析的 IPv6 地址。支持 GET、PUT、POST、PATCH 和 HTTP(S) URL。
- **保存行为**: 校验成功后先写同目录临时文件并原子替换，再切换运行配置。校验失败返回 HTTP 400，写盘失败返回 HTTP 500，均保留原运行配置。目录须可写。启动时仅文件不存在会使用空配置，已有配置不可读、格式错误或未通过校验时会明确报错并退出。

#### 测试 Webhook (Test Webhook)

- **URL**: `POST /api/test-webhook`
- **描述**: 不保存配置。设为 `"preview": true` 时只预览。省略或设为 `false` 会向目标发送真实请求，可能覆盖现有 DNS 记录。页面会在发送前显示目标站点、方法和示例组合地址并请求确认。
- **请求体**:
  ```json
  {
    "task": { ...Task对象... },
    "fake_ip": "2001:db8::1", // 模拟检测到的 IP
    "preview": true
  }
  ```
- **响应**: 预览返回 JSON，包含 `method`、`target` 和 `combined_ip`。真实发送返回文本，参数错误返回 4xx，远端请求失败返回 HTTP 502。

#### 手动触发任务 (Manual Trigger)

- **URL**: `POST /api/trigger/:task_name`
- **描述**: 手动触发已存在的任务。任务必须开启 `allow_api_trigger`。`enabled` 只控制自动执行。
- **请求体**:
  ```json
  {
    "ip": "2001:db8::1" // 使用此 IP 进行组合和触发
  }
  ```
- **响应**:
  ```json
  {
    "status": "success", // 或 "error"
    "message": "Webhook triggered"
  }
  ```

### 3. 网络状态和实时日志

前端通过 Server-Sent Events (SSE) 接收当前网络状态和日志。

- **URL**: `GET /events`
- **协议**: EventSource
- **数据格式**: 每条消息的 `data` 字段为一个 JSON 对象。
- 连接建立时先用 `network` 事件发送**网络状态**，之后在选中接口或地址变化时推送。使用 `source.addEventListener("network", handler)` 接收。示例数据为 `{"interface":"eth0","address":"2001:db8::1","prefix":"2001:db8::"}`，其中 `prefix` 是 /64 网络地址。暂无可用地址时，`address` 和 `prefix` 为 `null`。未指定且未选中接口时，`interface` 也为 `null`。
- 默认的 `message` 事件从旧到新重放最近的 `log_limit` 条**历史日志**，随后推送新日志。

**日志对象结构**:

```json
{
  "timestamp": "2023-10-27 10:00:00",
  "source": "Netlink",
  "level": "info", // "info" | "success" | "error" | "debug"
  "message": "Detected new IPv6 prefix from: 2001:db8::1"
}
```

## 变量替换

在 Webhook URL 和 Body 中可以使用以下变量：

- `{{combined_ip}}`: 组合后的完整 IPv6 地址（前缀 + 后缀）。
- `{{prefix}}`: 检测到的前缀（格式如 `2001:db8::/64`）。
- `{{original_ip}}`: 接口上检测到的原始 IPv6 地址。
- `{{input_ip}}`: 手动触发时输入的地址或测试时指定的 `fake_ip`。

## 安装与运行

### Docker (推荐)

项目提供了 `Dockerfile`，可以直接构建 Docker 镜像运行。

1.  **构建镜像**:

    ```bash
    # 使用 BuildKit，只需准备目标架构的二进制文件
    make x86_64 # ARM64 主机使用 make aarch64
    docker build -t prefixddns .
    ```

2.  **运行容器**:

    ```bash
    docker run -d \
      --name prefixddns \
      --network host \
      -v $(pwd)/data:/data \
      prefixddns
    ```

    - 建议使用 `--network host` 以便容器能准确监听宿主机的 Netlink 事件。
    - 挂载 `/data` 目录以持久化保存 `config.json`。

### 手动编译运行

1.  **交叉编译**:
    项目提供了 `Makefile` 用于方便地进行交叉编译（主要针对 musl libc）。
    - **x86_64-unknown-linux-musl**:
      ```bash
      make x86_64
      ```
    - **aarch64-unknown-linux-musl**:
      ```bash
      make aarch64
      ```

    > **注意**: 编译需要安装对应的交叉编译器 (如 `x86_64-linux-gcc` 或 `aarch64-linux-gcc`)。

2.  **常规构建**:

    ```bash
    cargo build --release
    ```

3.  **运行**:

    ```bash
    ./target/release/prefixddns
    ```

    **命令行参数**:
    - `-d, --work-dir <PATH>`: 设置工作目录。
    - `-c, --config <FILE>`: 指定配置文件路径（默认为 `config.json`）。
    - `-p, --port <PORT>`: 指定 Web 服务器端口（默认为 `3000`）。
    - `-i, --interface <NAME>`: 指定要监听的网络接口（如 `eth0`）。如果不指定，则监听所有接口。

4.  **访问**:
    打开浏览器访问 `http://localhost:3000`。

## 目录结构

- `src/`: Rust 源代码
  - `main.rs`: 主程序入口
  - `netlink.rs`: 网络监听模块
  - `scheduler.rs`: 任务调度与重试
  - `webhook.rs`: 地址拼接、模板渲染与请求发送
  - `web.rs`: Web 服务器与 API 实现
  - `config.rs`: 配置管理
  - `logging.rs`: 日志处理模块
- `static/`: 前端静态资源 (HTML/CSS/JS)
- `config.json`: 配置文件 (首次保存时生成)
- `Makefile`: 交叉编译脚本
