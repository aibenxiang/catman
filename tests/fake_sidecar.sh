#!/bin/sh
set -eu

cmd="${1:-}"
shift || true

case "$cmd" in
  draw-preset)
    os_name="macos"
    while [ "$#" -gt 0 ]; do
      case "$1" in
        --os)
          os_name="${2:-macos}"
          shift 2
          ;;
        *)
          shift
          ;;
      esac
    done
    case "$os_name" in
      macos)
        echo '{"navigator":{"userAgent":"Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:148.0) Gecko/20100101 Firefox/148.0","platform":"MacIntel"},"screen":{"width":2560,"height":1440},"webgl":{"unmaskedRenderer":"Apple M1, or similar"}}'
        ;;
      windows)
        echo '{"navigator":{"userAgent":"Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:148.0) Gecko/20100101 Firefox/148.0","platform":"Win32"},"screen":{"width":1920,"height":1080},"webgl":{"unmaskedRenderer":"ANGLE (NVIDIA, NVIDIA GeForce RTX 3060 Direct3D11 vs_5_0 ps_5_0)"}}'
        ;;
      linux)
        echo '{"navigator":{"userAgent":"Mozilla/5.0 (X11; Linux x86_64; rv:148.0) Gecko/20100101 Firefox/148.0","platform":"Linux x86_64"},"screen":{"width":1920,"height":1080},"webgl":{"unmaskedRenderer":"Mesa Intel(R) UHD Graphics 630"}}'
        ;;
      *)
        echo "invalid os: $os_name" >&2
        exit 2
        ;;
    esac
    ;;
  proxy-check)
    proxy_url=""
    while [ "$#" -gt 0 ]; do
      case "$1" in
        --proxy-url)
          proxy_url="${2:-}"
          shift 2
          ;;
        *)
          shift
          ;;
      esac
    done
    if [ "$proxy_url" = "socks5://127.0.0.1:1" ]; then
      echo '{"ok":false,"exit_ip":null,"country":null,"region":null,"city":null,"timezone":null,"org":null,"latency_ms":5,"error":"Failed to connect to 127.0.0.1 port 1"}'
    else
      echo '{"ok":true,"exit_ip":"203.0.113.10","country":"US","region":"California","city":"San Jose","timezone":"America/Los_Angeles","org":"Test ISP","latency_ms":12}'
    fi
    ;;
  serve)
    cfg_path=""
    while [ "$#" -gt 0 ]; do
      case "$1" in
        --config)
          cfg_path="${2:-}"
          shift 2
          ;;
        *)
          shift
          ;;
      esac
    done
    if [ "${FAKE_SIDECAR_FAIL:-0}" = "1" ]; then
      echo "simulated launch crash on stderr" >&2
      exit 1
    fi
    if [ -n "${FAKE_SIDECAR_PORT_CHECK:-}" ] && [ -n "$cfg_path" ]; then
      cp "$cfg_path" "$FAKE_SIDECAR_PORT_CHECK"
    fi
    trap 'exit 0' TERM INT
    echo 'READY {"ws":"ws://127.0.0.1:1/camoucat"}'
    while true; do
      sleep 1
    done
    ;;
  *)
    echo "unknown command: $cmd" >&2
    exit 2
    ;;
esac
