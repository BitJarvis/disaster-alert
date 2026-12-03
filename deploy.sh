#!/usr/bin/env bash
# disaster-alert Docker Compose 一键部署与运维脚本
# 兼容 macOS Bash 3.2 与 Linux Bash 4/5，不依赖外部解析器。

set -euo pipefail

# 固定切换到脚本所在目录，确保任意工作目录下均可定位 compose.yaml 与 .env
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd "$SCRIPT_DIR" || exit 1

readonly SERVICE_NAME="disaster-alert"
readonly CONTAINER_UID="10001"
readonly CONTAINER_GID="10001"
readonly HEALTH_WAIT_SECONDS=30

# 全局运行参数
CMD=""
NO_GIT_PULL=false
SKIP_CHOWN=false
FOLLOW_LOGS=false

# 解析后的非敏感配置（由 resolve_runtime_settings 填充）
DATA_DIR="./data"
SERVER_PORT="30010"
SERVER_PUBLISH_HOST="127.0.0.1"
JIAN_ENABLED="true"
INSTANCE_TERMS_ACCEPTED="false"

# -----------------------------
# 日志与通用辅助函数
# -----------------------------

log_info() {
  printf '[INFO] %s\n' "$*" >&2
}

log_ok() {
  printf '[ OK ] %s\n' "$*" >&2
}

log_warn() {
  printf '[WARN] %s\n' "$*" >&2
}

log_err() {
  printf '[ERR ] %s\n' "$*" >&2
}

to_lower() {
  printf '%s' "$1" | tr '[:upper:]' '[:lower:]'
}

trim_whitespace() {
  local s="$1"
  # 去除前导空白
  s="${s#"${s%%[![:space:]]*}"}"
  # 去除尾随空白
  s="${s%"${s##*[![:space:]]}"}"
  printf '%s' "$s"
}

print_help() {
  cat <<'EOF'
disaster-alert Docker Compose 部署与运维脚本

用法:
  ./deploy.sh [命令] [选项]

命令（省略命令时默认执行 pull）:
  pull, --pull        拉取代码并拉取 GHCR 预构建镜像启动（默认，适合小内存服务器）
  build, --build      拉取代码并在本机从源码构建镜像后启动
  restart, --restart  重启 disaster-alert 容器并等待健康检查就绪
  down, --down        停止并移除容器（不会删除 DATA_DIR 中的持久化数据）
  status, --status    查看容器状态、/health、/api/status 及持久化目录状态
  logs, --logs        实时追踪容器最近 100 行及后续日志
  migrate, --migrate  从旧版 sled (/data/disaster-alert.db) 一次性迁移到 Fjall
  check, --check      仅执行离线部署前自检（不依赖 Docker，不修改文件与权限）
  help, -h, --help    显示本帮助信息

通用选项:
  --no-git-pull       跳过 git pull --ff-only
  --skip-chown        跳过 DATA_DIR 的 10001:10001 属主设置（适用于 rootless Docker 等）
  -f, --follow        在 pull / build / restart 完成后自动追踪容器日志

常用示例:
  ./deploy.sh                    # 默认：更新代码 -> 预检 -> 拉取 GHCR 镜像并后台启动
  ./deploy.sh build -f           # 本机源码构建启动并实时查看日志
  ./deploy.sh pull --no-git-pull # 不拉取 Git，仅按当前仓库配置更新镜像并重启
  ./deploy.sh check              # 仅校验 .env 配置与宿主机进程冲突
  ./deploy.sh migrate            # 停服后执行旧版 sled -> Fjall 迁移
  ./deploy.sh status             # 检查服务运行状态与数据文件权限
EOF
}

# -----------------------------
# 参数解析
# -----------------------------

set_command() {
  local next_cmd="$1"
  if [[ -n "$CMD" ]]; then
    log_err "不能同时指定多个命令：$CMD 与 $next_cmd"
    log_err "请运行 ./deploy.sh --help 查看用法。"
    exit 2
  fi
  CMD="$next_cmd"
}

parse_args() {
  while [[ $# -gt 0 ]]; do
    case "$1" in
      pull|--pull)
        set_command "pull"
        ;;
      build|--build)
        set_command "build"
        ;;
      restart|--restart)
        set_command "restart"
        ;;
      down|--down)
        set_command "down"
        ;;
      status|--status)
        set_command "status"
        ;;
      logs|--logs)
        set_command "logs"
        ;;
      migrate|--migrate)
        set_command "migrate"
        ;;
      check|--check)
        set_command "check"
        ;;
      help|-h|--help)
        print_help
        exit 0
        ;;
      --no-git-pull)
        NO_GIT_PULL=true
        ;;
      --skip-chown)
        SKIP_CHOWN=true
        ;;
      -f|--follow)
        FOLLOW_LOGS=true
        ;;
      *)
        log_err "未知参数：$1"
        log_err "请运行 ./deploy.sh --help 查看可用命令与选项。"
        exit 2
        ;;
    esac
    shift
  done

  if [[ -z "$CMD" ]]; then
    CMD="pull"
  fi
}

# -----------------------------
# 安全读取 .env（禁止 source / eval，严禁回显任何密钥）
# -----------------------------

read_env_value() {
  local target_key="$1"
  local env_file="$SCRIPT_DIR/.env"
  local found_val=""
  local line=""
  local trimmed=""
  local key_part=""
  local raw_val=""
  local val_len=0
  local first_char=""
  local last_char=""

  if [[ ! -f "$env_file" ]]; then
    return 0
  fi

  while IFS= read -r line || [[ -n "$line" ]]; do
    # 去掉 CRLF 回车符
    line="${line%$'\r'}"
    trimmed="$(trim_whitespace "$line")"

    # 跳过空行与注释行
    if [[ -z "$trimmed" || "${trimmed#\#}" != "$trimmed" ]]; then
      continue
    fi

    # 兼容可选 export 前缀
    if [[ "${trimmed#export }" != "$trimmed" ]]; then
      trimmed="$(trim_whitespace "${trimmed#export }")"
    elif [[ "${trimmed#export	}" != "$trimmed" ]]; then
      trimmed="$(trim_whitespace "${trimmed#export	}")"
    fi

    # 必须包含等号
    if [[ "$trimmed" != *=* ]]; then
      continue
    fi

    key_part="$(trim_whitespace "${trimmed%%=*}")"
    if [[ "$key_part" != "$target_key" ]]; then
      continue
    fi

    raw_val="$(trim_whitespace "${trimmed#*=}")"
    val_len=${#raw_val}

    if [[ $val_len -ge 2 ]]; then
      first_char="${raw_val:0:1}"
      last_char="${raw_val:$((val_len - 1)):1}"
      if [[ "$first_char" == '"' && "$last_char" == '"' ]]; then
        found_val="${raw_val:1:$((val_len - 2))}"
        continue
      elif [[ "$first_char" == "'" && "$last_char" == "'" ]]; then
        found_val="${raw_val:1:$((val_len - 2))}"
        continue
      fi
    fi

    # 未加引号时去除行内空白+#注释
    if [[ "$raw_val" == *[[:space:]]#* ]]; then
      raw_val="${raw_val%%[[:space:]]#*}"
      raw_val="$(trim_whitespace "$raw_val")"
    fi
    found_val="$raw_val"
  done < "$env_file"

  printf '%s' "$found_val"
}

resolve_setting() {
  local key="$1"
  local default_val="$2"
  local val=""

  # 进程环境变量优先（兼容 compose 变量替换优先级，且不在 set -u 下报错）
  val="$(printenv "$key" 2>/dev/null || true)"
  if [[ -z "$val" ]]; then
    val="$(read_env_value "$key")"
  fi
  if [[ -z "$val" ]]; then
    val="$default_val"
  fi
  printf '%s' "$val"
}

resolve_runtime_settings() {
  DATA_DIR="$(resolve_setting "DATA_DIR" "./data")"
  SERVER_PORT="$(resolve_setting "SERVER_PORT" "30010")"
  SERVER_PUBLISH_HOST="$(resolve_setting "SERVER_PUBLISH_HOST" "127.0.0.1")"
  JIAN_ENABLED="$(resolve_setting "JIAN_ENABLED" "true")"
  INSTANCE_TERMS_ACCEPTED="$(resolve_setting "INSTANCE_TERMS_ACCEPTED" "false")"
}

# -----------------------------
# 预检与冲突检测
# -----------------------------

preflight_env_check() {
  local env_file="$SCRIPT_DIR/.env"
  local detail_url=""
  local signing_key=""
  local jian_refresh_token=""
  local jian_login_key=""
  local terms_lower=""
  local jian_lower=""
  local signing_key_re='^[A-Za-z0-9_-]{43}$'
  local token_file=""

  if [[ ! -f "$env_file" ]]; then
    log_err "未找到 $env_file 文件。"
    log_err "请先执行：cp .env.example .env，并填写 ALERT_DETAIL_BASE_URL、ALERT_SIGNING_KEY 等必要配置。"
    exit 1
  fi

  resolve_runtime_settings

  # 1. 校验 ALERT_DETAIL_BASE_URL
  detail_url="$(resolve_setting "ALERT_DETAIL_BASE_URL" "")"
  if [[ -z "$detail_url" ]]; then
    log_err "ALERT_DETAIL_BASE_URL 未设置（为空）。请在 .env 中配置可公网/客户端访问的详情页根地址（建议使用 HTTPS）。"
    exit 1
  fi
  case "$detail_url" in
    https://alert.example.com|https://alerts.example.com|http://alert.example.com|http://alerts.example.com)
      log_err "ALERT_DETAIL_BASE_URL 仍为示例占位值（$detail_url），请在 .env 中修改为实际部署域名。"
      exit 1
      ;;
  esac
  if [[ "$detail_url" != http://* && "$detail_url" != https://* ]]; then
    log_err "ALERT_DETAIL_BASE_URL 必须以 http:// 或 https:// 开头（当前值：$detail_url）。"
    exit 1
  fi

  # 2. 校验 ALERT_SIGNING_KEY（严禁输出密钥明文或片段）
  signing_key="$(resolve_setting "ALERT_SIGNING_KEY" "")"
  if [[ -z "$signing_key" || "$signing_key" == "replace-with-32-byte-base64url-private-key" || "$signing_key" == "生成的私钥" ]]; then
    log_err "ALERT_SIGNING_KEY 未设置或仍为示例占位值。"
    log_err "请运行以下命令生成 32 字节无填充 URL-safe Base64 私钥并写入 .env："
    log_err "  openssl rand 32 | base64 | tr '+/' '-_' | tr -d '=\\n'"
    exit 1
  fi
  if [[ ! "$signing_key" =~ $signing_key_re ]]; then
    log_err "ALERT_SIGNING_KEY 格式不合法（长度须为 43 位，且仅允许 A-Z、a-z、0-9、-、_，不可含 +、/、=）。"
    log_err "请运行以下命令重新生成 URL-safe Base64 私钥并替换 .env 中该字段："
    log_err "  openssl rand 32 | base64 | tr '+/' '-_' | tr -d '=\\n'"
    exit 1
  fi

  # 3. 检查 INSTANCE_TERMS_ACCEPTED
  terms_lower="$(to_lower "$INSTANCE_TERMS_ACCEPTED")"
  if [[ "$terms_lower" != "true" ]]; then
    log_warn "INSTANCE_TERMS_ACCEPTED 当前为 '$INSTANCE_TERMS_ACCEPTED'：服务仍可运行，但会拒绝新增与覆盖订阅。请阅读 README.md「使用与部署责任」并确认后设为 true。"
  fi

  # 4. 检查 Jian Project 凭据（严禁打印密钥值）
  jian_lower="$(to_lower "$JIAN_ENABLED")"
  if [[ "$jian_lower" != "false" ]]; then
    token_file="${DATA_DIR%/}/jian-project-token.json"
    jian_refresh_token="$(resolve_setting "JIAN_REFRESH_TOKEN" "")"
    jian_login_key="$(resolve_setting "JIAN_LOGIN_KEY" "")"
    if [[ ! -f "$token_file" && -z "$jian_refresh_token" && -z "$jian_login_key" ]]; then
      log_warn "已启用 JIAN_ENABLED，但未检测到 $token_file，且 .env 中 JIAN_REFRESH_TOKEN 与 JIAN_LOGIN_KEY 均为空。"
      log_warn "请前往 https://auth.sismotide.top/ 申请一次性密钥 lk_... 填入 .env 的 JIAN_LOGIN_KEY=（否则 Jian 通道将无法连接）。"
    fi
  fi

  log_ok ".env 配置预检通过。"
}

docker_available_quiet() {
  command -v docker >/dev/null 2>&1 \
    && docker compose version >/dev/null 2>&1 \
    && docker info >/dev/null 2>&1
}

check_host_process_conflict() {
  local all_pids=""
  local container_id=""
  local container_pid=""
  local pid=""
  local conflict_pids=""
  local is_container_proc=false

  if ! command -v pgrep >/dev/null 2>&1; then
    log_warn "未检测到 pgrep，跳过宿主机裸机 disaster-alert 进程冲突检查。"
    return 0
  fi

  all_pids="$(pgrep -x disaster-alert 2>/dev/null || true)"
  if [[ -z "$all_pids" ]]; then
    log_ok "未发现宿主机裸机 disaster-alert 进程冲突。"
    return 0
  fi

  if docker_available_quiet; then
    container_id="$(docker compose ps -q "$SERVICE_NAME" 2>/dev/null || true)"
    if [[ -n "$container_id" ]]; then
      container_pid="$(docker inspect -f '{{.State.Pid}}' "$container_id" 2>/dev/null || true)"
    fi
  fi

  for pid in $all_pids; do
    if [[ "$pid" == "$$" ]]; then
      continue
    fi
    if [[ -n "$container_pid" && "$container_pid" != "0" && "$pid" == "$container_pid" ]]; then
      continue
    fi

    is_container_proc=false
    if [[ -r "/proc/$pid/cgroup" ]]; then
      if grep -Eq 'docker|containerd|libpod|kubepods' "/proc/$pid/cgroup" 2>/dev/null; then
        is_container_proc=true
      fi
    fi
    if [[ "$is_container_proc" == "true" ]]; then
      continue
    fi

    if [[ -z "$conflict_pids" ]]; then
      conflict_pids="$pid"
    else
      conflict_pids="${conflict_pids},${pid}"
    fi
  done

  if [[ -n "$conflict_pids" ]]; then
    log_err "检测到宿主机正在运行非容器 disaster-alert 进程（PID: $conflict_pids）："
    ps -o pid,ppid,user,args -p "$conflict_pids" >&2 || true
    log_err "Fjall 数据库同一时刻仅允许一个进程打开。请先停止宿主机进程（例如 systemctl stop disaster-alert 或 kill），然后再运行容器。"
    exit 1
  fi

  log_ok "未发现宿主机裸机 disaster-alert 进程冲突。"
}

# -----------------------------
# Docker 环境与数据目录权限
# -----------------------------

require_docker() {
  if ! command -v docker >/dev/null 2>&1; then
    log_err "未找到 docker 命令，请先安装 Docker Engine。"
    exit 1
  fi
  if ! docker compose version >/dev/null 2>&1; then
    log_err "当前 Docker 不支持 'docker compose'（Compose v2），请安装或升级 docker-compose-plugin。"
    exit 1
  fi
  if ! docker info >/dev/null 2>&1; then
    log_err "无法连接到 Docker daemon。请确认 Docker 服务已启动，且当前用户具备访问权限（如加入 docker 用户组或使用 sudo）。"
    exit 1
  fi
}

prepare_data_dir() {
  local os_name=""
  local current_uid=""

  if [[ -z "$DATA_DIR" || "$DATA_DIR" == "/" || "$DATA_DIR" == "$HOME" ]]; then
    log_err "DATA_DIR 配置不安全（当前值：'$DATA_DIR'），已中止目录初始化。"
    exit 1
  fi

  mkdir -p "$DATA_DIR"

  if [[ "$SKIP_CHOWN" == "true" ]]; then
    log_info "已指定 --skip-chown，跳过设置 $DATA_DIR 属主。"
    return 0
  fi

  os_name="$(uname -s)"
  if [[ "$os_name" == "Darwin" ]]; then
    log_info "检测到 macOS 环境：Docker Desktop 会自动映射挂载目录权限，跳过 chown $CONTAINER_UID:$CONTAINER_GID。"
    return 0
  fi

  current_uid="$(id -u)"
  if [[ "$current_uid" == "0" ]]; then
    chown -R "${CONTAINER_UID}:${CONTAINER_GID}" "$DATA_DIR"
    log_ok "已确保 $DATA_DIR 属主为 ${CONTAINER_UID}:${CONTAINER_GID}。"
    return 0
  fi

  # 仅当存在非 10001:10001 的文件或目录时才尝试 sudo chown，避免每次升级都弹出密码提示
  if ! find "$DATA_DIR" \( ! -uid "$CONTAINER_UID" -o ! -gid "$CONTAINER_GID" \) -print -quit 2>/dev/null | grep -q .; then
    log_ok "$DATA_DIR 权限已为 ${CONTAINER_UID}:${CONTAINER_GID}。"
    return 0
  fi

  if command -v sudo >/dev/null 2>&1; then
    log_info "需要将 $DATA_DIR 属主设置为 ${CONTAINER_UID}:${CONTAINER_GID}（容器非 root 用户读写权限）..."
    sudo chown -R "${CONTAINER_UID}:${CONTAINER_GID}" "$DATA_DIR"
    log_ok "已将 $DATA_DIR 属主设置为 ${CONTAINER_UID}:${CONTAINER_GID}。"
  else
    log_err "$DATA_DIR 存在非 ${CONTAINER_UID}:${CONTAINER_GID} 属主的文件，且当前非 root 且未安装 sudo。"
    log_err "请以 root 运行：chown -R ${CONTAINER_UID}:${CONTAINER_GID} \"$DATA_DIR\"，或如使用 rootless Docker 请追加 --skip-chown。"
    exit 1
  fi
}

# -----------------------------
# Git 更新与启动后健康等待
# -----------------------------

maybe_git_pull() {
  if [[ "$NO_GIT_PULL" == "true" ]]; then
    log_info "已指定 --no-git-pull，跳过代码拉取。"
    return 0
  fi

  if ! command -v git >/dev/null 2>&1; then
    log_warn "未检测到 git，跳过代码拉取。"
    return 0
  fi

  if ! git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
    log_info "当前目录不是 Git 仓库，跳过代码拉取。"
    return 0
  fi

  if ! git rev-parse --abbrev-ref --symbolic-full-name '@{u}' >/dev/null 2>&1; then
    log_warn "当前 Git 分支未配置上游跟踪分支，跳过 git pull --ff-only。"
    return 0
  fi

  log_info "正在拉取最新代码（git pull --ff-only）..."
  git pull --ff-only
  log_ok "代码已是最新。"
}

build_probe_host() {
  if [[ "$SERVER_PUBLISH_HOST" == "0.0.0.0" || "$SERVER_PUBLISH_HOST" == "::" || -z "$SERVER_PUBLISH_HOST" ]]; then
    printf '127.0.0.1'
  else
    printf '%s' "$SERVER_PUBLISH_HOST"
  fi
}

wait_for_healthy() {
  local probe_host=""
  local health_url=""
  local elapsed=0
  local cid=""
  local state_status=""
  local health_status=""

  probe_host="$(build_probe_host)"
  health_url="http://${probe_host}:${SERVER_PORT}/health"

  log_info "等待容器就绪（最长 ${HEALTH_WAIT_SECONDS}s，探测地址：$health_url）..."

  while [[ $elapsed -lt $HEALTH_WAIT_SECONDS ]]; do
    cid="$(docker compose ps -q "$SERVICE_NAME" 2>/dev/null || true)"
    if [[ -n "$cid" ]]; then
      state_status="$(docker inspect -f '{{.State.Status}}' "$cid" 2>/dev/null || true)"
      case "$state_status" in
        exited|dead|restarting)
          log_err "容器状态异常（$state_status），以下为最近 40 行日志："
          docker compose logs --tail=40 "$SERVICE_NAME" >&2 || true
          exit 1
          ;;
      esac

      health_status="$(docker inspect -f '{{if .State.Health}}{{.State.Health.Status}}{{end}}' "$cid" 2>/dev/null || true)"
      if [[ "$health_status" == "healthy" ]]; then
        log_ok "容器健康检查已通过（healthy）。"
        return 0
      fi
    fi

    if command -v curl >/dev/null 2>&1; then
      if curl -fsS --max-time 2 "$health_url" >/dev/null 2>&1; then
        log_ok "健康检查接口响应正常（$health_url）。"
        return 0
      fi
    fi

    sleep 2
    elapsed=$((elapsed + 2))
  done

  log_warn "在 ${HEALTH_WAIT_SECONDS}s 内尚未确认就绪（容器可能仍在启动或健康检查周期内）。"
  log_warn "请执行 './deploy.sh status' 或 './deploy.sh logs' 查看实时状态。"
}

post_deploy_jian_reminder() {
  local jian_login_key=""
  local token_file=""

  jian_login_key="$(read_env_value "JIAN_LOGIN_KEY")"
  token_file="${DATA_DIR%/}/jian-project-token.json"

  if [[ -n "$jian_login_key" && -f "$token_file" ]]; then
    log_info "提示：$token_file 已存在，若日志已确认 Jian 刷新令牌落盘成功，可清空 .env 中的 JIAN_LOGIN_KEY=（一次性密钥兑换后即失效）。"
  fi
}

# -----------------------------
# 子命令执行入口
# -----------------------------

cmd_pull() {
  maybe_git_pull
  preflight_env_check
  check_host_process_conflict
  require_docker
  prepare_data_dir

  log_info "正在拉取预构建镜像（docker compose pull）..."
  if ! docker compose pull; then
    log_err "docker compose pull 失败。"
    log_err "排查建议："
    log_err "  1. 请确认 GitHub Actions 镜像构建已完成，且 GHCR 包已设为 Public（或先执行 docker login ghcr.io）。"
    log_err "  2. 如需直接在本机源码编译启动，请运行：./deploy.sh build --no-git-pull"
    exit 1
  fi

  log_info "正在启动服务（docker compose up -d --no-build）..."
  docker compose up -d --no-build
  wait_for_healthy
  post_deploy_jian_reminder

  if [[ "$FOLLOW_LOGS" == "true" ]]; then
    exec docker compose logs -f --tail=100 "$SERVICE_NAME"
  fi
}

cmd_build() {
  maybe_git_pull
  preflight_env_check
  check_host_process_conflict
  require_docker
  prepare_data_dir

  log_info "正在从本机源码构建并启动服务（docker compose up -d --build）..."
  docker compose up -d --build
  wait_for_healthy
  post_deploy_jian_reminder

  if [[ "$FOLLOW_LOGS" == "true" ]]; then
    exec docker compose logs -f --tail=100 "$SERVICE_NAME"
  fi
}

cmd_restart() {
  resolve_runtime_settings
  require_docker

  log_info "正在重启 $SERVICE_NAME..."
  docker compose restart "$SERVICE_NAME"
  wait_for_healthy

  if [[ "$FOLLOW_LOGS" == "true" ]]; then
    exec docker compose logs -f --tail=100 "$SERVICE_NAME"
  fi
}

cmd_down() {
  resolve_runtime_settings
  require_docker

  log_info "正在停止并移除容器（docker compose down）..."
  docker compose down
  log_ok "容器已停止（持久化目录 $DATA_DIR 中的数据与令牌未受影响）。"
}

cmd_status() {
  local probe_host=""
  local base_url=""
  local status_json=""
  local fjall_dir=""
  local token_file=""

  resolve_runtime_settings
  require_docker

  log_info "容器运行状态（docker compose ps）："
  docker compose ps

  probe_host="$(build_probe_host)"
  base_url="http://${probe_host}:${SERVER_PORT}"

  if command -v curl >/dev/null 2>&1; then
    printf '\n'
    log_info "健康探测（$base_url/health）："
    if curl -fsS --max-time 3 "$base_url/health"; then
      printf '\n'
    else
      log_warn "/health 请求失败（服务未监听或端口未暴露到 $probe_host:$SERVER_PORT）。"
    fi

    printf '\n'
    log_info "运行状态摘要（$base_url/api/status）："
    status_json="$(curl -fsS --max-time 3 "$base_url/api/status" 2>/dev/null || true)"
    if [[ -n "$status_json" ]]; then
      if command -v jq >/dev/null 2>&1; then
        printf '%s\n' "$status_json" | jq .
      elif command -v python3 >/dev/null 2>&1; then
        printf '%s\n' "$status_json" | python3 -m json.tool
      else
        printf '%s\n' "$status_json"
      fi
    else
      log_warn "/api/status 请求失败。"
    fi
  else
    log_warn "未安装 curl，跳过 HTTP 接口探测。"
  fi

  fjall_dir="${DATA_DIR%/}/disaster-alert.fjall"
  token_file="${DATA_DIR%/}/jian-project-token.json"

  printf '\n'
  log_info "持久化目录与文件状态（仅检查元信息，不读取内容）："
  if [[ -e "$fjall_dir" ]]; then
    ls -ld "$fjall_dir"
  else
    log_warn "Fjall 数据库目录尚不存在：$fjall_dir"
  fi
  if [[ -e "$token_file" ]]; then
    ls -ld "$token_file"
  else
    log_info "Jian 令牌持久化文件尚不存在：$token_file"
  fi
}

cmd_logs() {
  require_docker
  exec docker compose logs -f --tail=100 "$SERVICE_NAME"
}

cmd_migrate() {
  local old_db_dir=""
  local new_db_dir=""
  local running_cid=""
  local running_state=""

  preflight_env_check
  check_host_process_conflict
  require_docker

  running_cid="$(docker compose ps -q "$SERVICE_NAME" 2>/dev/null || true)"
  if [[ -n "$running_cid" ]]; then
    running_state="$(docker inspect -f '{{.State.Status}}' "$running_cid" 2>/dev/null || true)"
    if [[ "$running_state" == "running" || "$running_state" == "restarting" ]]; then
      log_err "容器 $SERVICE_NAME 当前处于 $running_state 状态。"
      log_err "迁移期间严禁同时运行应用实例，请先执行：./deploy.sh down"
      exit 1
    fi
  fi

  old_db_dir="${DATA_DIR%/}/disaster-alert.db"
  new_db_dir="${DATA_DIR%/}/disaster-alert.fjall"

  if [[ ! -d "$old_db_dir" ]]; then
    log_err "未找到旧版 sled 数据库目录：$old_db_dir"
    exit 1
  fi
  if [[ -e "$new_db_dir" ]]; then
    log_err "目标 Fjall 数据库目录已存在：$new_db_dir"
    log_err "为避免覆盖已有数据，已取消迁移。如需重迁请先手动备份并移走目标目录。"
    exit 1
  fi

  prepare_data_dir

  log_info "开始在容器内执行 sled -> Fjall 迁移..."
  docker compose run --rm --entrypoint disaster-alert-migrate \
    "$SERVICE_NAME" /data/disaster-alert.db /data/disaster-alert.fjall
  log_ok "数据迁移完成！接下来可执行 ./deploy.sh 启动服务。"
}

cmd_check() {
  local fjall_dir=""
  local token_file=""

  preflight_env_check
  check_host_process_conflict

  fjall_dir="${DATA_DIR%/}/disaster-alert.fjall"
  token_file="${DATA_DIR%/}/jian-project-token.json"

  log_info "数据目录配置：DATA_DIR=$DATA_DIR（服务端口：$SERVER_PUBLISH_HOST:$SERVER_PORT）"
  if [[ -d "$DATA_DIR" ]]; then
    if [[ -e "$fjall_dir" ]]; then
      log_ok "已存在 Fjall 数据库目录：$fjall_dir"
    else
      log_info "Fjall 数据库目录尚不存在：$fjall_dir（首次启动或迁移时会自动创建）"
    fi
    if [[ -f "$token_file" ]]; then
      log_ok "已存在 Jian 持久化令牌文件：$token_file"
    else
      log_info "Jian 持久化令牌文件尚不存在：$token_file"
    fi
  else
    log_info "宿主机目录 $DATA_DIR 尚未创建（正式启动时脚本会自动创建并设置权限）。"
  fi

  log_ok "离线部署前自检完成。"
}

main() {
  parse_args "$@"

  case "$CMD" in
    pull)
      cmd_pull
      ;;
    build)
      cmd_build
      ;;
    restart)
      cmd_restart
      ;;
    down)
      cmd_down
      ;;
    status)
      cmd_status
      ;;
    logs)
      cmd_logs
      ;;
    migrate)
      cmd_migrate
      ;;
    check)
      cmd_check
      ;;
    *)
      log_err "内部未知命令：$CMD"
      exit 2
      ;;
  esac
}

main "$@"
