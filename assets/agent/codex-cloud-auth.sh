# The Blaxel proxy injects credentials for the selected OpenAI service.
# These VM markers choose the mode at launch and contain no credential.
mode=$1
shift
auth_home="${CODEX_HOME:-$HOME/.codex}"
if [ "$(readlink "$auth_home/auth.json" 2>/dev/null || :)" = .tod-cloud-auth.json ] &&
   [ -f "$auth_home/.tod-cloud-auth.json" ]; then
    unset OPENAI_API_KEY CODEX_API_KEY CODEX_ACCESS_TOKEN OPENAI_BASE_URL CODEX_AUTHAPI_BASE_URL
    export MODEL_PROVIDER=openai
    managed='{"model_provider":"openai","forced_login_method":"chatgpt","cli_auth_credentials_store":"file","chatgpt_base_url":"https://chatgpt.com/backend-api/"}'
    if [ "$mode" = cli ]; then
        cli=$1
        shift
        exec "$cli" -c 'model_provider="openai"' -c 'forced_login_method="chatgpt"' -c 'cli_auth_credentials_store="file"' -c 'chatgpt_base_url="https://chatgpt.com/backend-api/"' "$@"
    fi
elif [ -f /opt/tod/codex-cloud-subscription ]; then
    unset OPENAI_API_KEY CODEX_API_KEY OPENAI_BASE_URL CODEX_AUTHAPI_BASE_URL
    export CODEX_ACCESS_TOKEN=at-tod-subscription-placeholder-injected-by-proxy
    export NODE_USE_ENV_PROXY=1 MODEL_PROVIDER=openai
    managed='{"model_provider":"openai","forced_login_method":"chatgpt","chatgpt_base_url":"https://chatgpt.com/backend-api/"}'
    if [ "$mode" = cli ]; then
        cli=$1
        shift
        exec "$cli" -c 'model_provider="openai"' -c 'forced_login_method="chatgpt"' -c 'chatgpt_base_url="https://chatgpt.com/backend-api/"' "$@"
    fi
elif [ -f /opt/tod/codex-cloud-api ]; then
    export TOD_CODEX_PROXY_KEY=sk-tod-placeholder-injected-by-proxy
    export NODE_USE_ENV_PROXY=1
    managed='{"model_provider":"tod-openai","model_providers":{"tod-openai":{"name":"TOD OpenAI","base_url":"https://api.openai.com/v1","env_key":"TOD_CODEX_PROXY_KEY","wire_api":"responses","requires_openai_auth":false}}}'
    if [ "$mode" = cli ]; then
        cli=$1
        shift
        exec "$cli" -c 'model_provider="tod-openai"' -c 'model_providers.tod-openai={name="TOD OpenAI",base_url="https://api.openai.com/v1",env_key="TOD_CODEX_PROXY_KEY",wire_api="responses",requires_openai_auth=false}' "$@"
    fi
else
    exec "$@"
fi

if [ -n "${CODEX_CONFIG:-}" ]; then
    CODEX_CONFIG=$(node -e '
        try {
            const existing = JSON.parse(process.env.CODEX_CONFIG);
            const managed = JSON.parse(process.argv[1]);
            console.log(JSON.stringify({
                ...existing,
                ...managed,
                model_providers: {...existing.model_providers, ...managed.model_providers}
            }));
        } catch {
            console.error("Invalid CODEX_CONFIG for managed Codex sign-in");
            process.exit(1);
        }
    ' "$managed") || exit 1
else
    CODEX_CONFIG=$managed
fi
export CODEX_CONFIG
exec "$@"
