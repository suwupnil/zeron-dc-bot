#!/usr/bin/env bash
# ==============================================================================
# zeron-dc-bot — Automated Linux/macOS VM Installer
# ==============================================================================
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/suwupnil/zeron-dc-bot/main/scripts/install.sh | bash
# Or run locally:
#   ./scripts/install.sh
# ==============================================================================

set -eo pipefail

# Text formatting
BOLD="\033[1m"
GREEN="\033[0;32m"
CYAN="\033[0;36m"
YELLOW="\033[0;33m"
RED="\033[0;31m"
MAGENTA="\033[0;35m"
RESET="\033[0m"

REPO_OWNER="suwupnil"
REPO_NAME="zeron-dc-bot"

# Read user input handling both direct terminal and piped curl execution
prompt_read() {
    local prompt_msg="$1"
    local var_name="$2"
    local default_val="$3"
    local input=""

    if [ "${NON_INTERACTIVE:-0}" = "1" ]; then
        # Automated non-interactive mode: read directly from stdin
        printf "%b" "$prompt_msg"
        read -r input || input=""
    elif [ -t 0 ]; then
        # stdin is directly attached to a terminal
        printf "%b" "$prompt_msg"
        read -r input || input=""
    elif [ -c /dev/tty ]; then
        # stdin is piped (e.g. curl ... | bash), read from /dev/tty
        printf "%b" "$prompt_msg" > /dev/tty
        read -r input < /dev/tty || input=""
    else
        # Fallback
        printf "%b" "$prompt_msg"
        read -r input || input=""
    fi

    # Strip leading/trailing whitespace and carriage returns
    input="$(echo "$input" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//' | tr -d '\r')"

    if [ -z "$input" ] && [ -n "$default_val" ]; then
        input="$default_val"
    fi

    eval "$var_name=\"\$input\""
}

prompt_secret() {
    local prompt_msg="$1"
    local var_name="$2"
    local input=""

    if [ "${NON_INTERACTIVE:-0}" = "1" ]; then
        printf "%b" "$prompt_msg"
        read -r input || input=""
    elif [ -t 0 ]; then
        printf "%b" "$prompt_msg"
        read -r -s input || input=""
        echo ""
    elif [ -c /dev/tty ]; then
        printf "%b" "$prompt_msg" > /dev/tty
        read -r -s input < /dev/tty || input=""
        echo "" > /dev/tty
    else
        printf "%b" "$prompt_msg"
        read -r input || input=""
    fi

    # Strip leading/trailing whitespace and carriage returns
    input="$(echo "$input" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//' | tr -d '\r')"

    eval "$var_name=\"\$input\""
}

# Elevation helper
run_as_root() {
    if [ "$EUID" -eq 0 ]; then
        "$@"
    else
        if command -v sudo &>/dev/null; then
            sudo "$@"
        else
            printf "%bError: 'sudo' is required to execute: %s%b\n" "$RED" "$*" "$RESET" >&2
            exit 1
        fi
    fi
}

echo ""
printf "%b" "${CYAN}${BOLD}"
cat << 'EOF'
  _____                         _        _           _   
 |__  /___ _ __ ___  _ __      | |      | |         | |  
   / // _ \ '__/ _ \| '_ \  ___| |___ __| |___  ___ | |_ 
  / /|  __/ | | (_) | | | |/ __| / __/ _` | __|/ _ \| __|
 /____\___|_|  \___/|_| |_|\___|_\___\__,_\__| \___/ \__|
EOF
printf "%b" "${RESET}"
printf "%b\n" "${BOLD}   Sidnorez — Discord AI Assistant${RESET}"
printf "%b\n\n" "${CYAN}================================================================${RESET}"

# 1. System & Architecture Detection
OS="$(uname -s)"
ARCH="$(uname -m)"

case "$OS" in
    Linux)
        case "$ARCH" in
            x86_64|amd64) TARGET="x86_64-unknown-linux-gnu" ;;
            aarch64|arm64) TARGET="aarch64-unknown-linux-gnu" ;;
            *)
                printf "%bError: Unsupported Linux architecture: %s%b\n" "$RED" "$ARCH" "$RESET" >&2
                exit 1
                ;;
        esac
        ;;
    Darwin)
        case "$ARCH" in
            x86_64) TARGET="x86_64-apple-darwin" ;;
            arm64|aarch64) TARGET="aarch64-apple-darwin" ;;
            *)
                printf "%bError: Unsupported macOS architecture: %s%b\n" "$RED" "$ARCH" "$RESET" >&2
                exit 1
                ;;
        esac
        ;;
    *)
        printf "%bError: Unsupported operating system: %s%b\n" "$RED" "$OS" "$RESET" >&2
        exit 1
        ;;
esac

printf "%b✔ Detected Platform:%b %s (%s)\n" "$GREEN" "$RESET" "$OS" "$TARGET"

# Check required utilities
for cmd in curl tar; do
    if ! command -v "$cmd" &>/dev/null; then
        printf "%bMissing required tool: %s. Attempting to install...%b\n" "$YELLOW" "$cmd" "$RESET"
        if command -v apt-get &>/dev/null; then
            run_as_root apt-get update -y && run_as_root apt-get install -y "$cmd"
        elif command -v dnf &>/dev/null; then
            run_as_root dnf install -y "$cmd"
        elif command -v yum &>/dev/null; then
            run_as_root yum install -y "$cmd"
        elif command -v pacman &>/dev/null; then
            run_as_root pacman -Sy --noconfirm "$cmd"
        else
            printf "%bError: Please install '%s' and rerun the installer.%b\n" "$RED" "$cmd" "$RESET" >&2
            exit 1
        fi
    fi
done

# 2. Determine Installation Targets
TARGET_USER="${SUDO_USER:-$USER}"
TARGET_HOME=$(eval echo "~$TARGET_USER")
INSTALL_DIR="${INSTALL_DIR:-$TARGET_HOME/sidnorez}"
BIN_DIR="${BIN_DIR:-/usr/local/bin}"

printf "%b✔ Install Directory:%b %s\n" "$GREEN" "$RESET" "$INSTALL_DIR"
printf "%b✔ Binary Location:%b   %s/sidnorez\n\n" "$GREEN" "$RESET" "$BIN_DIR"

# 3. Download and Install Prebuilt Binary from GitHub Actions
printf "%b===> Step 1: Downloading prebuilt binary from GitHub...%b\n" "$CYAN" "$RESET"

if [ "${SKIP_DOWNLOAD:-0}" = "1" ] || [ "${1:-}" = "--skip-download" ]; then
    printf "%bSkipping binary download (SKIP_DOWNLOAD=1 / --skip-download).%b\n\n" "$YELLOW" "$RESET"
else
    TMP_DIR="$(mktemp -d /tmp/sidnorez-install.XXXXXX)"
    cleanup() {
        rm -rf "$TMP_DIR"
    }
    trap cleanup EXIT

    VERSION="${VERSION:-latest}"
    if [ "$VERSION" = "latest" ]; then
        DOWNLOAD_URL="https://github.com/${REPO_OWNER}/${REPO_NAME}/releases/latest/download/sidnorez-${TARGET}.tar.gz"
        API_URL="https://api.github.com/repos/${REPO_OWNER}/${REPO_NAME}/releases/latest"
    else
        DOWNLOAD_URL="https://github.com/${REPO_OWNER}/${REPO_NAME}/releases/download/${VERSION}/sidnorez-${TARGET}.tar.gz"
        API_URL="https://api.github.com/repos/${REPO_OWNER}/${REPO_NAME}/releases/tags/${VERSION}"
    fi
    printf "Fetching: %b%s%b\n" "$CYAN" "$DOWNLOAD_URL" "$RESET"

    DOWNLOAD_SUCCESS=false
    if curl -fSL --progress-bar "$DOWNLOAD_URL" -o "$TMP_DIR/sidnorez.tar.gz"; then
        DOWNLOAD_SUCCESS=true
    else
        # Fallback 1: query GitHub Releases API for specified version/tag
        printf "%bDirect download link not ready yet, checking release assets via GitHub API...%b\n" "$YELLOW" "$RESET"
        LATEST_JSON=$(curl -sSL "$API_URL" 2>/dev/null || true)
        ASSET_URL=$(echo "$LATEST_JSON" | grep "browser_download_url" | grep "${TARGET}.tar.gz" | head -n 1 | cut -d '"' -f 4 || true)

        if [ -n "$ASSET_URL" ]; then
            printf "Found asset: %s\n" "$ASSET_URL"
            if curl -fSL --progress-bar "$ASSET_URL" -o "$TMP_DIR/sidnorez.tar.gz"; then
                DOWNLOAD_SUCCESS=true
            fi
        fi

        # Fallback 2: search full releases list if tag pointer is not yet assigned
        if [ "$DOWNLOAD_SUCCESS" = false ]; then
            RELEASES_LIST=$(curl -sSL "https://api.github.com/repos/${REPO_OWNER}/${REPO_NAME}/releases" 2>/dev/null || true)
            ASSET_URL=$(echo "$RELEASES_LIST" | grep "browser_download_url" | grep "${TARGET}.tar.gz" | head -n 1 | cut -d '"' -f 4 || true)
            if [ -n "$ASSET_URL" ]; then
                printf "Found asset from releases list: %s\n" "$ASSET_URL"
                if curl -fSL --progress-bar "$ASSET_URL" -o "$TMP_DIR/sidnorez.tar.gz"; then
                    DOWNLOAD_SUCCESS=true
                fi
            fi
        fi
    fi

    if [ "$DOWNLOAD_SUCCESS" = false ]; then
        printf "\n%bError: Could not download prebuilt release binary for %s.%b\n" "$RED" "$TARGET" "$RESET" >&2
        printf "%bPlease verify that GitHub Actions has built and published releases for %s/%s.%b\n" "$YELLOW" "$REPO_OWNER" "$REPO_NAME" "$RESET" >&2
        exit 1
    fi

    tar -xzf "$TMP_DIR/sidnorez.tar.gz" -C "$TMP_DIR"

    if [ ! -f "$TMP_DIR/sidnorez" ]; then
        printf "%bError: Binary 'sidnorez' not found in downloaded archive.%b\n" "$RED" "$RESET" >&2
        exit 1
    fi

    chmod +x "$TMP_DIR/sidnorez"

    if [ -f "$TMP_DIR/sidnorez.agent.mjs" ]; then
        mkdir -p "$INSTALL_DIR/magpie"
        cp "$TMP_DIR/sidnorez.agent.mjs" "$INSTALL_DIR/magpie/sidnorez.agent.mjs"
        chown -R "$TARGET_USER:$TARGET_USER" "$INSTALL_DIR/magpie" 2>/dev/null || true
    fi

    if [ -w "$BIN_DIR" ] || (! [ -e "$BIN_DIR" ] && [ -w "$(dirname "$BIN_DIR")" ]); then
        mkdir -p "$BIN_DIR"
        cp "$TMP_DIR/sidnorez" "$BIN_DIR/sidnorez"
        chmod +x "$BIN_DIR/sidnorez"
    else
        run_as_root mkdir -p "$BIN_DIR"
        run_as_root cp "$TMP_DIR/sidnorez" "$BIN_DIR/sidnorez"
        run_as_root chmod +x "$BIN_DIR/sidnorez"
    fi

    printf "%b✔ Binary successfully installed to %s/sidnorez%b\n\n" "$GREEN" "$BIN_DIR" "$RESET"
fi

# 4. Interactive Configuration Wizard (.env)
printf "%b===> Step 2: Environment Configuration (.env)%b\n" "$CYAN" "$RESET"

mkdir -p "$INSTALL_DIR"
chown "$TARGET_USER:$TARGET_USER" "$INSTALL_DIR" 2>/dev/null || true

ENV_FILE="$INSTALL_DIR/.env"
RECONFIGURE=true

if [ -f "$ENV_FILE" ]; then
    printf "%bExisting configuration found at %s%b\n" "$YELLOW" "$ENV_FILE" "$RESET"
    prompt_read "Do you want to reconfigure your .env settings? [y/N]: " KEEP_EXISTING "n"
    if [[ ! "$KEEP_EXISTING" =~ ^[Yy]$ ]]; then
        RECONFIGURE=false
        printf "%b✔ Keeping existing configuration.%b\n\n" "$GREEN" "$RESET"
    fi
fi

if [ "$RECONFIGURE" = true ]; then
    printf "\n%b--- Mandatory Discord Credentials ---%b\n" "$BOLD" "$RESET"

    # DISCORD_TOKEN
    DISCORD_TOKEN=""
    while [ -z "$DISCORD_TOKEN" ]; do
        prompt_read "1. Discord Bot Token (from Discord Developer Portal -> Bot -> Token): " DISCORD_TOKEN ""
        if [ -z "$DISCORD_TOKEN" ]; then
            printf "%bDiscord Bot Token is required.%b\n" "$RED" "$RESET"
        fi
    done

    # APPLICATION_ID
    APPLICATION_ID=""
    while [ -z "$APPLICATION_ID" ]; do
        prompt_read "2. Discord Application ID (from Developer Portal -> General Information): " APPLICATION_ID ""
        if [ -z "$APPLICATION_ID" ]; then
            printf "%bDiscord Application ID is required.%b\n" "$RED" "$RESET"
        elif [[ ! "$APPLICATION_ID" =~ ^[0-9]+$ ]]; then
            printf "%bDiscord Application ID must be a numeric snowflake (e.g. 123456789012345678).%b\n" "$RED" "$RESET"
            APPLICATION_ID=""
        fi
    done

    # GUILD_ID (Optional)
    while true; do
        prompt_read "3. Guild ID for fast testing (Optional, press Enter to register commands globally): " GUILD_ID ""
        if [ -z "$GUILD_ID" ] || [[ "$GUILD_ID" =~ ^[0-9]+$ ]]; then
            break
        else
            printf "%bGuild ID must be a numeric snowflake if provided.%b\n" "$RED" "$RESET"
        fi
    done

    printf "\n%b--- Sidnorez Agent Configuration ---%b\n" "$BOLD" "$RESET"
    prompt_read "4. Default Model (e.g., devin/swe-2-flash, or press Enter for Magpie default): " DEFAULT_MODEL ""
    DEFAULT_PROJECT_DIR_FALLBACK="${TARGET_HOME}/projects"
    prompt_read "5. Default Project / Workspace Directory [${DEFAULT_PROJECT_DIR_FALLBACK}]: " DEFAULT_PROJECT_DIR "${DEFAULT_PROJECT_DIR_FALLBACK}"
    prompt_read "6. Command Prefix [!z]: " COMMAND_PREFIX "!z"

    # Ensure default project directory exists
    mkdir -p "$DEFAULT_PROJECT_DIR" 2>/dev/null || true
    chown "$TARGET_USER:$TARGET_USER" "$DEFAULT_PROJECT_DIR" 2>/dev/null || true

    printf "\n%b--- Cloudflare Clef (Intelligent Chatter Filter) ---%b\n" "$BOLD" "$RESET"
    printf "Cloudflare Clef uses Workers AI (@cf/cloudflare/clef-flash) to evaluate if multi-user\n"
    printf "conversations in text channels are directing requests to the bot.\n"
    printf "If not configured, the bot automatically uses an intelligent heuristic fallback.\n\n"
    prompt_read "Do you want to configure Cloudflare Clef? [y/N]: " SETUP_CLEF "n"

    CF_ACCOUNT_ID=""
    CF_API_TOKEN=""
    CF_MODEL="@cf/cloudflare/clef-flash"
    CF_ENDPOINT=""

    if [[ "$SETUP_CLEF" =~ ^[Yy]$ ]]; then
        while [ -z "$CF_ACCOUNT_ID" ]; do
            prompt_read "  • Cloudflare Account ID: " CF_ACCOUNT_ID ""
            if [ -z "$CF_ACCOUNT_ID" ]; then
                printf "  %bCloudflare Account ID is required when Clef is enabled.%b\n" "$RED" "$RESET"
            fi
        done

        while [ -z "$CF_API_TOKEN" ]; do
            prompt_read "  • Cloudflare API Token (Workers AI Read/Edit): " CF_API_TOKEN ""
            if [ -z "$CF_API_TOKEN" ]; then
                printf "  %bCloudflare API Token is required when Clef is enabled.%b\n" "$RED" "$RESET"
            fi
        done

        prompt_read "  • Cloudflare Model [@cf/cloudflare/clef-flash]: " CF_MODEL "@cf/cloudflare/clef-flash"
        prompt_read "  • Custom AI Endpoint URL (press Enter to skip): " CF_ENDPOINT ""
        printf "%b✔ Cloudflare Clef configuration collected.%b\n" "$GREEN" "$RESET"
    else
        printf "%bClef skipped. The bot will automatically use the built-in conversational heuristic fallback.%b\n" "$CYAN" "$RESET"
    fi

    printf "\n%b--- Multimodal Media Processing (Speech-to-Text & OCR) ---%b\n" "$BOLD" "$RESET"
    printf "zeron-dc-bot supports incoming Discord images, voice notes, stickers, and documents.\n"
    printf "Voice notes are transcoded with ffmpeg and transcribed with Cloudflare Whisper or OpenAI Whisper.\n"
    printf "Images can be processed with Cloudflare vision models or local Tesseract OCR.\n\n"
    prompt_read "Do you want to customize Media / STT / OCR settings? [y/N]: " SETUP_MEDIA "n"

    MEDIA_CACHE_DIR="./media_cache"
    MEDIA_MAX_IMAGE_BYTES="25000000"
    MEDIA_MAX_AUDIO_BYTES="25000000"
    MEDIA_MAX_FILE_BYTES="50000000"
    FFMPEG_PATH="ffmpeg"
    STT_PROVIDER="groq"
    STT_MODEL="whisper-large-v3-turbo"
    GROQ_API_KEY=""
    OPENAI_API_KEY=""
    OCR_PROVIDER="cloudflare"
    OCR_MODEL="@cf/llava-hf/llava-1.5-7b-hf"
    TESSERACT_PATH="tesseract"

    if [[ "$SETUP_MEDIA" =~ ^[Yy]$ ]]; then
        prompt_read "  • Media Cache Directory [./media_cache]: " MEDIA_CACHE_DIR "./media_cache"
        prompt_read "  • Speech-to-Text Provider (groq, cloudflare, openai, none) [groq]: " STT_PROVIDER "groq"
        case "$STT_PROVIDER" in
            groq)
                prompt_read "  • STT Model [whisper-large-v3-turbo]: " STT_MODEL "whisper-large-v3-turbo"
                prompt_secret "  • Groq API Key (GROQ_API_KEY): " GROQ_API_KEY
                ;;
            openai)
                prompt_read "  • STT Model [whisper-1]: " STT_MODEL "whisper-1"
                prompt_secret "  • OpenAI API Key (OPENAI_API_KEY): " OPENAI_API_KEY
                ;;
            cloudflare)
                prompt_read "  • Cloudflare STT Model [@cf/openai/whisper]: " STT_MODEL "@cf/openai/whisper"
                ;;
            *)
                STT_PROVIDER="none"
                ;;
        esac

        prompt_read "  • OCR / Vision Provider (cloudflare, tesseract, none) [cloudflare]: " OCR_PROVIDER "cloudflare"
        case "$OCR_PROVIDER" in
            tesseract)
                prompt_read "  • Path to tesseract binary [tesseract]: " TESSERACT_PATH "tesseract"
                if ! command -v "$TESSERACT_PATH" &>/dev/null; then
                    printf "  %bNotice: '%s' not found. Ensure tesseract is installed on the host for local OCR.%b\n" "$YELLOW" "$TESSERACT_PATH" "$RESET"
                fi
                ;;
            cloudflare)
                prompt_read "  • Cloudflare OCR Model [@cf/llava-hf/llava-1.5-7b-hf]: " OCR_MODEL "@cf/llava-hf/llava-1.5-7b-hf"
                ;;
            *)
                OCR_PROVIDER="none"
                ;;
        esac

        prompt_read "  • Path to ffmpeg binary [ffmpeg]: " FFMPEG_PATH "ffmpeg"
        if ! command -v "$FFMPEG_PATH" &>/dev/null; then
            printf "  %bNotice: ffmpeg not found at '%s'. Required to transcode Discord voice notes to WAV for STT.%b\n" "$YELLOW" "$FFMPEG_PATH" "$RESET"
        fi

        printf "%b✔ Multimodal media settings collected.%b\n" "$GREEN" "$RESET"
    else
        if ! command -v "$FFMPEG_PATH" &>/dev/null; then
            printf "%bTip: 'ffmpeg' is recommended for Discord voice note transcription.%b\n" "$YELLOW" "$RESET"
        fi
        printf "%bUsing default media settings (STT: Cloudflare Whisper, OCR: Cloudflare vision, ffmpeg: %s).%b\n" "$CYAN" "$FFMPEG_PATH" "$RESET"
    fi

    # Ensure media cache directory exists
    if [[ "$MEDIA_CACHE_DIR" = /* ]]; then
        mkdir -p "$MEDIA_CACHE_DIR" 2>/dev/null || true
        chown "$TARGET_USER:$TARGET_USER" "$MEDIA_CACHE_DIR" 2>/dev/null || true
    else
        mkdir -p "${INSTALL_DIR}/${MEDIA_CACHE_DIR}" 2>/dev/null || true
        chown "$TARGET_USER:$TARGET_USER" "${INSTALL_DIR}/${MEDIA_CACHE_DIR}" 2>/dev/null || true
    fi

    printf "\n%b--- Discord Embedded Activities (/magpie & /terminal) ---%b\n" "$BOLD" "$RESET"
    printf "To enable embedded Magpie Web UI and VM Terminal activities in Discord,\n"
    printf "the bot requires your Cloudflare Worker URL and the shared UPDATE_SECRET.\n"
    printf "Both are required to safely coordinate activity switching for /magpie and /terminal.\n\n"
    prompt_read "Do you want to configure Discord Activities? [y/N]: " SETUP_ACTIVITIES "n"

    MAGPIE_URL=""
    UPDATE_SECRET=""

    if [[ "$SETUP_ACTIVITIES" =~ ^[Yy]$ ]]; then
        while [ -z "$MAGPIE_URL" ]; do
            prompt_read "  • Cloudflare Worker URL (e.g., https://magpie-activity.<subdomain>.workers.dev): " MAGPIE_URL ""
            if [ -z "$MAGPIE_URL" ]; then
                printf "  %bWorker URL is required for Discord Activities.%b\n" "$RED" "$RESET"
            fi
        done

        while [ -z "$UPDATE_SECRET" ]; do
            prompt_secret "  • UPDATE_SECRET (shared Worker auth secret): " UPDATE_SECRET
            if [ -z "$UPDATE_SECRET" ]; then
                printf "  %bUPDATE_SECRET is required to coordinate launch mode with Worker.%b\n" "$RED" "$RESET"
            fi
        done
        printf "%b✔ Discord Activities configuration collected.%b\n" "$GREEN" "$RESET"
    else
        printf "%bActivities skipped. Note: /magpie and /terminal will require MAGPIE_URL and UPDATE_SECRET in .env to function.%b\n" "$CYAN" "$RESET"
    fi

    # Generate .env file
    cat << EOF > "$ENV_FILE"
# ==============================================================================
# zeron-dc-bot Configuration (.env)
# Generated automatically by zeron-dc-bot installer
# ==============================================================================

# Discord Configuration
DISCORD_TOKEN=${DISCORD_TOKEN}
APPLICATION_ID=${APPLICATION_ID}
EOF

    if [ -n "$GUILD_ID" ]; then
        echo "GUILD_ID=${GUILD_ID}" >> "$ENV_FILE"
    else
        echo "# GUILD_ID=" >> "$ENV_FILE"
    fi

    cat << EOF >> "$ENV_FILE"

# Sidnorez Configuration
DEFAULT_PROJECT_DIR=${DEFAULT_PROJECT_DIR}
EOF

    if [ -n "$DEFAULT_MODEL" ]; then
        echo "DEFAULT_MODEL=${DEFAULT_MODEL}" >> "$ENV_FILE"
    else
        echo "# DEFAULT_MODEL=" >> "$ENV_FILE"
    fi

    cat << EOF >> "$ENV_FILE"

# Bot Behavior
AUTO_CREATE_SESSIONS=true
COMMAND_PREFIX=${COMMAND_PREFIX}
SESSION_STORAGE_PATH=${INSTALL_DIR}/sessions.json

# Logging
RUST_LOG=info
EOF

    if [ -n "$CF_ACCOUNT_ID" ] && [ -n "$CF_API_TOKEN" ]; then
        cat << EOF >> "$ENV_FILE"

# Cloudflare Decision Model Configuration (Clef Flash)
CLOUDFLARE_ACCOUNT_ID=${CF_ACCOUNT_ID}
CLOUDFLARE_API_TOKEN=${CF_API_TOKEN}
CLOUDFLARE_MODEL=${CF_MODEL}
EOF
        if [ -n "$CF_ENDPOINT" ]; then
            echo "CLOUDFLARE_AI_ENDPOINT=${CF_ENDPOINT}" >> "$ENV_FILE"
        fi
    else
        cat << 'EOF' >> "$ENV_FILE"

# Cloudflare Decision Model Configuration (Clef Flash)
# Unconfigured: The bot automatically operates using an intelligent conversational heuristic fallback.
# CLOUDFLARE_ACCOUNT_ID=
# CLOUDFLARE_API_TOKEN=
# CLOUDFLARE_MODEL=@cf/cloudflare/clef-flash
# CLOUDFLARE_AI_ENDPOINT=
EOF
    fi

    cat << EOF >> "$ENV_FILE"

# Multimodal & Media Processing Configuration
MEDIA_CACHE_DIR=${MEDIA_CACHE_DIR}
MEDIA_MAX_IMAGE_BYTES=${MEDIA_MAX_IMAGE_BYTES}
MEDIA_MAX_AUDIO_BYTES=${MEDIA_MAX_AUDIO_BYTES}
MEDIA_MAX_FILE_BYTES=${MEDIA_MAX_FILE_BYTES}
FFMPEG_PATH=${FFMPEG_PATH}
STT_PROVIDER=${STT_PROVIDER}
STT_MODEL=${STT_MODEL}
EOF

    if [ -n "$GROQ_API_KEY" ]; then
        echo "GROQ_API_KEY=${GROQ_API_KEY}" >> "$ENV_FILE"
    else
        echo "GROQ_API_KEY=" >> "$ENV_FILE"
    fi

    if [ -n "$OPENAI_API_KEY" ]; then
        echo "OPENAI_API_KEY=${OPENAI_API_KEY}" >> "$ENV_FILE"
    else
        echo "OPENAI_API_KEY=" >> "$ENV_FILE"
    fi

    cat << EOF >> "$ENV_FILE"
OCR_PROVIDER=${OCR_PROVIDER}
OCR_MODEL=${OCR_MODEL}
TESSERACT_PATH=${TESSERACT_PATH}
EOF

    if [ -n "$MAGPIE_URL" ] && [ -n "$UPDATE_SECRET" ]; then
        cat << EOF >> "$ENV_FILE"

# Magpie & Terminal Discord Embedded Activities (Required for /magpie and /terminal)
MAGPIE_URL=${MAGPIE_URL}
UPDATE_SECRET=${UPDATE_SECRET}
EOF
    else
        cat << 'EOF' >> "$ENV_FILE"

# Magpie & Terminal Discord Embedded Activities (Required for /magpie and /terminal)
# MAGPIE_URL=https://magpie-activity.your-worker.workers.dev
# UPDATE_SECRET=your_update_secret_token_here
EOF
    fi

    chmod 600 "$ENV_FILE"
    chown "$TARGET_USER:$TARGET_USER" "$ENV_FILE" 2>/dev/null || true
    printf "\n%b✔ Saved configuration to %s (permissions: 0600)%b\n\n" "$GREEN" "$ENV_FILE" "$RESET"
fi

# 4b. Install Magpie (if missing) and Register zeron-dc-bot Agent Plugin
printf "%b===> Step 2b: Magpie Gateway & Agent Plugin Setup%b\n" "$CYAN" "$RESET"

run_as_target_user() {
    if [ "$(id -un)" = "$TARGET_USER" ]; then
        "$@"
    elif command -v sudo &>/dev/null; then
        sudo -u "$TARGET_USER" HOME="$TARGET_HOME" "$@"
    else
        su - "$TARGET_USER" -c "$(printf '%q ' "$@")"
    fi
}

find_magpie_bin() {
    if command -v magpie &>/dev/null; then
        command -v magpie
    elif [ -x "${TARGET_HOME}/.local/bin/magpie" ]; then
        echo "${TARGET_HOME}/.local/bin/magpie"
    elif [ -x "/Applications/magpie.app/Contents/MacOS/magpie" ]; then
        echo "/Applications/magpie.app/Contents/MacOS/magpie"
    else
        echo ""
    fi
}

MAGPIE_BIN="$(find_magpie_bin)"
if [ -z "$MAGPIE_BIN" ]; then
    printf "%bMagpie CLI not found. Installing Magpie...%b\n" "$YELLOW" "$RESET"
    if [ "${NON_INTERACTIVE:-0}" = "1" ] || true; then
        run_as_target_user sh -c 'curl -fsSL https://usemagpie.ai/install.sh | sh' || true
    fi
    MAGPIE_BIN="$(find_magpie_bin)"
fi

PLUGIN_DEST="${INSTALL_DIR}/magpie/sidnorez.agent.mjs"
if [ ! -f "$PLUGIN_DEST" ]; then
    mkdir -p "${INSTALL_DIR}/magpie"
    SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")" 2>/dev/null && pwd || true)"
    if [ -n "$SCRIPT_DIR" ] && [ -f "${SCRIPT_DIR}/../magpie/sidnorez.agent.mjs" ]; then
        cp "${SCRIPT_DIR}/../magpie/sidnorez.agent.mjs" "$PLUGIN_DEST"
    else
        curl -fsSL "https://raw.githubusercontent.com/${REPO_OWNER}/${REPO_NAME}/main/magpie/sidnorez.agent.mjs" -o "$PLUGIN_DEST" || true
    fi
    chown -R "$TARGET_USER:$TARGET_USER" "${INSTALL_DIR}/magpie" 2>/dev/null || true
fi

SIDNOREZ_MAGPIE_CFG="${TARGET_HOME}/.config/sidnorez/magpie.json"
if [ ! -f "$SIDNOREZ_MAGPIE_CFG" ]; then
    mkdir -p "$(dirname "$SIDNOREZ_MAGPIE_CFG")"
    echo '{}' > "$SIDNOREZ_MAGPIE_CFG"
    chown -R "$TARGET_USER:$TARGET_USER" "${TARGET_HOME}/.config/sidnorez" 2>/dev/null || true
fi

if [ -n "$MAGPIE_BIN" ] && [ -f "$PLUGIN_DEST" ]; then
    if run_as_target_user "$MAGPIE_BIN" plugin add "$PLUGIN_DEST"; then
        printf "%b✔ Installed Magpie agent plugin from %s%b\n\n" "$GREEN" "$PLUGIN_DEST" "$RESET"
    else
        printf "%bNotice: Failed to register Magpie plugin automatically; run: %s plugin add %s%b\n\n" "$YELLOW" "$MAGPIE_BIN" "$PLUGIN_DEST" "$RESET"
    fi
else
    printf "%bNotice: Magpie CLI unavailable; skipping plugin registration.%b\n\n" "$YELLOW" "$RESET"
fi

# 4b. Install Browser Engine (chrome-headless-shell / Chromium) & chrome-devtools-mcp
printf "%b===> Step 2b: Installing Browser Engine & chrome-devtools-mcp...%b\n" "$CYAN" "$RESET"
BROWSER_DIR="${TARGET_HOME}/.local/share/sidnorez/browser"
mkdir -p "$BROWSER_DIR"
chown -R "$TARGET_USER:$TARGET_USER" "$BROWSER_DIR" 2>/dev/null || true

if command -v npm &>/dev/null; then
    run_as_root npm install -g chrome-devtools-mcp@latest || run_as_target_user npm install -g chrome-devtools-mcp@latest || true
    if command -v chrome-devtools-mcp &>/dev/null; then
        printf "%b✔ Installed chrome-devtools-mcp (%s)%b\n" "$GREEN" "$(command -v chrome-devtools-mcp)" "$RESET"
    else
        printf "%bNotice: chrome-devtools-mcp not on global PATH; sidnorez will invoke it via npx.%b\n" "$YELLOW" "$RESET"
    fi

    # Install chrome-headless-shell (x86_64/macOS) or fall back to distribution Chromium (e.g., Linux ARM64)
    if ! find "$BROWSER_DIR" -name "chrome-headless-shell" -type f 2>/dev/null | grep -q .; then
        if [ "$OS" = "Linux" ] && [ "$(uname -m)" = "aarch64" ]; then
            if command -v apt-get &>/dev/null; then
                run_as_root apt-get update -qq || true
                run_as_root apt-get install -y chromium || run_as_root apt-get install -y chromium-browser || true
            fi
        else
            run_as_target_user npx -y @puppeteer/browsers install chrome-headless-shell@stable --path "$BROWSER_DIR" || true
            if [ "$OS" = "Linux" ] && command -v apt-get &>/dev/null; then
                run_as_root npx -y @puppeteer/browsers install chrome-headless-shell@stable --path "$BROWSER_DIR" --install-deps >/dev/null 2>&1 || true
            fi
        fi
    fi

    # Install TigerVNC + noVNC + openbox on Linux for on-demand headful /browser viewing
    if [ "$OS" = "Linux" ] && command -v apt-get &>/dev/null; then
        if ! command -v Xtigervnc &>/dev/null || [ ! -f /usr/share/novnc/vnc_lite.html ]; then
            echo "Installing TigerVNC, noVNC, websockify, and openbox for /browser..."
            run_as_root apt-get update -qq || true
            run_as_root apt-get install -y tigervnc-standalone-server novnc websockify openbox pulseaudio pulseaudio-utils xclip || true
        fi
    fi
else
    printf "%bNotice: npm not found; install Node.js/npm to enable chrome-devtools-mcp.%b\n" "$YELLOW" "$RESET"
fi
printf "\n"

# 5. Setup Systemd Service (Linux only)
if [ "$OS" = "Linux" ] && command -v systemctl &>/dev/null; then
    printf "%b===> Step 3: Systemd Daemon Service%b\n" "$CYAN" "$RESET"
    prompt_read "Would you like to install and enable sidnorez as a systemd service? [Y/n]: " SETUP_SYSTEMD "y"

    if [[ "$SETUP_SYSTEMD" =~ ^[Yy]$ ]]; then
        SERVICE_FILE="/etc/systemd/system/sidnorez.service"

        cat << EOF | run_as_root tee "$SERVICE_FILE" > /dev/null
[Unit]
Description=Sidnorez Discord AI Assistant
After=network.target

[Service]
Type=simple
User=${TARGET_USER}
WorkingDirectory=${INSTALL_DIR}
EnvironmentFile=-${INSTALL_DIR}/.env
Environment="PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:${TARGET_HOME}/.cargo/bin:${TARGET_HOME}/.local/bin"
ExecStart=${BIN_DIR}/sidnorez
Restart=always
RestartSec=5

[Install]
WantedBy=multi-user.target
EOF

        printf "%b✔ Created %s%b\n" "$GREEN" "$SERVICE_FILE" "$RESET"

        run_as_root systemctl daemon-reload
        run_as_root systemctl enable --now sidnorez.service

        sleep 1
        if systemctl is-active --quiet sidnorez.service; then
            printf "%b✔ sidnorez systemd service is active and running!%b\n\n" "$GREEN" "$RESET"
        else
            printf "%bNotice: Service installed. Status: %s%b\n\n" "$YELLOW" "$(systemctl is-active sidnorez.service || true)" "$RESET"
        fi
    fi
fi

# 6. Installation Summary
printf "%b================================================================%b\n" "$CYAN" "$RESET"
printf "%b🎉 Installation Complete!%b\n\n" "${GREEN}${BOLD}" "$RESET"
printf "  • Binary:       %b%s/sidnorez%b\n" "$BOLD" "$BIN_DIR" "$RESET"
printf "  • Config:       %b%s/.env%b\n" "$BOLD" "$INSTALL_DIR" "$RESET"
printf "  • State File:   %b%s/sessions.json%b\n" "$BOLD" "$INSTALL_DIR" "$RESET"

if [ "$OS" = "Linux" ] && command -v systemctl &>/dev/null; then
    printf "\n%bUseful Management Commands:%b\n" "$BOLD" "$RESET"
    printf "  • View live logs:       %bsudo journalctl -u sidnorez -f%b\n" "$CYAN" "$RESET"
    printf "  • Check service status: %bsudo systemctl status sidnorez%b\n" "$CYAN" "$RESET"
    printf "  • Restart bot:          %bsudo systemctl restart sidnorez%b\n" "$CYAN" "$RESET"
    printf "  • Stop bot:             %bsudo systemctl stop sidnorez%b\n" "$CYAN" "$RESET"
else
    printf "\n%bTo launch the bot manually:%b\n" "$BOLD" "$RESET"
    printf "  cd %s && %s/sidnorez\n" "$INSTALL_DIR" "$BIN_DIR"
fi
printf "%b================================================================%b\n\n" "$CYAN" "$RESET"
