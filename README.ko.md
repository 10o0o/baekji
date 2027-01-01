# baekji (백지)

[![CI](https://github.com/10o0o/baekji/actions/workflows/ci.yml/badge.svg)](https://github.com/10o0o/baekji/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/baekji.svg)](https://crates.io/crates/baekji)
[![GitHub Release](https://img.shields.io/github/v/release/10o0o/baekji)](https://github.com/10o0o/baekji/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

**[English](README.md)** | **한국어**

> **Simple is best.**
> 꼭 필요한 4개의 도구와 1k 미만 프롬프트만 남긴 백지 같은 Rust 코딩 에이전트입니다.

[빠른 시작](#빠른-시작) · [왜 baekji인가요?](#왜-baekji인가요) · [벤치마크](#벤치마크) · [프로바이더 연결](#프로바이더-연결) · [명령어·단축키](#자주-쓰는-명령어와-단축키) · [선택 설정](#선택-설정-examples) · [아키텍처](docs/architecture.md)

![baekji 대화형 TUI 데모](docs/assets/demo.gif)

*무편집 1배속 실제 실행 녹화 (`opencode-go/deepseek-v4.1-flash#high` — 19.3초, 4스텝, 78% 캐시, $0.0021).*

---

## 빠른 시작

### 1. 설치

1줄 셸 설치 (macOS, Linux 지원, 외부 의존성 없음, SHA-256 검증):

```bash
curl -fsSL https://raw.githubusercontent.com/10o0o/baekji/main/install.sh | sh
```

Homebrew (macOS, Linux):

```bash
brew install 10o0o/tap/baekji
```

Cargo (`crates.io` 또는 `cargo-binstall`):

```bash
cargo install baekji          # crates.io 소스 빌드 설치
cargo binstall baekji         # 또는 프리빌드 바이너리 바로 받기
```

<details>
<summary>직접 다운로드, 소스 빌드, 또는 3글자 단축 명령어(bkj) 추가하기</summary>

`macos-arm64`, `macos-x86_64`, `linux-x86_64`, 정적 `linux-x86_64-musl` 아카이브와 `.sha256` 체크섬은 [GitHub Releases](https://github.com/10o0o/baekji/releases/latest)에서도 직접 받을 수 있습니다.

`install.sh`로 `bkj` 단축 심볼릭 링크까지 함께 설치하려면 아래 명령을 실행합니다.

```bash
curl -fsSL https://raw.githubusercontent.com/10o0o/baekji/main/install.sh | BAEKJI_ALIAS_BKJ=1 sh
```

또는 셸 alias나 심볼릭 링크를 직접 등록합니다.

```bash
alias bkj='baekji'
# 또는: ln -sfn "$(command -v baekji)" ~/.local/bin/bkj
```

소스에서 직접 빌드하는 방법입니다.

```bash
git clone https://github.com/10o0o/baekji.git
cd baekji
cargo build --release --bin baekji
ln -sfn "$PWD/target/release/baekji" ~/.local/bin/baekji
```

</details>

### 2. 바로 실행하기

설정 파일 없이도 바로 켜집니다. 프로젝트 폴더에서 `baekji`를 실행한 뒤 `/connect`로 원하는 프로바이더를 연결하세요.

```bash
baekji            # 대화형 TUI 시작
baekji -c         # 현재 저장소의 최근 세션 이어서 실행
baekji -p "..."   # 비대화형 단일 실행 (--mode json 지원)
baekji doctor     # 설정, 연결된 프로바이더, OS 샌드박스, 로컬 도구 상태 점검
```

---

## 왜 baekji인가요?

백지(白紙)는 아무것도 덧칠하지 않은 깨끗한 흰 종이를 뜻합니다.

최근 코딩 에이전트들은 시스템 프롬프트가 길어지고, 기능이 겹치는 도구와 플러그인 계층이 계속 쌓이고 있습니다. 그러다 보면 모델이 코드보다 하네스 규칙을 읽는 데 더 많은 토큰과 시간을 쓰게 됩니다.

`baekji`는 반대 방향을 택했습니다. **Simple is best.** 켜자마자 바로 반응하고, 컨텍스트를 아끼며, 사용하는 모델과 네이티브 프로토콜로 직접 통신한 뒤 조용히 뒤로 물러나는 도구입니다.

- 핵심 도구 4종: `read`(중복 읽기 방지, 심볼 아웃라인, 비전 폴백을 지원하는 PNG/JPEG/GIF/WEBP 멀티모달 이미지 읽기), 인프로세스 `grep`(`ripgrep`), 무상태 `bash`(즉시 `stdin` EOF, `&` 백그라운드 프로세스 보존, 15초 무폴링 비동기 분리, 통과한 테스트 출력 자동 압축), 4단계 퍼지 `apply_patch`만 남겼습니다.
- 네이티브 프로토콜 직결: 중간 래퍼 없이 OpenAI Responses(WebSocket, SSE 폴백, Codex Lark Grammar), OpenAI Chat Completions(`reasoning_content` 보존), Anthropic Messages(프롬프트 캐시 지점)와 직접 통신합니다.
- 터미널 중심 TUI: 종료 시 터미널을 깔끔하게 복원하는 AlternateScreen TUI, 스트리밍 중 히스토리 스크롤 락을 지원하는 부드러운 마우스 휠 스크롤, 드래그·더블/트리플클릭 자동 복사, 스트리밍 실시간 표 렌더링, 4탭 인터랙티브 `/permissions` 패널, TUI 전용 `ask_user` 구조화 질문 카드, 클립보드 이미지 붙여넣기(`Alt+V` / `Ctrl+V` → `[Image #N]`), OS 샌드박스 기반 `auto-edit` 승인, `/undo`와 `/rewind`, 분기형 `.jsonl` 세션, 선택형 0토큰 셸 훅을 제공합니다.
- 의도적으로 뺀 기능: 무거운 플러그인 런타임, 수만 토큰짜리 프롬프트 고정 비용, Node.js나 Python 의존성, 타사 도구 인증 파일 접근은 넣지 않았습니다.

## 벤치마크

외부 컨테이너 공개 평가는 공식 Harbor 0.32.0(`harbor run`)과 공식 `task.toml` 타임아웃 및 리소스 규격 그대로 실행했습니다. 리포지토리와 행동 마이크로 평가는 동일 Linux `x86_64` 호스트의 격리 `bwrap`과 Docker 클린룸에서 외부 벤치마크와 GitHub 접근을 차단하고 결정론적 테스트로 채점했습니다. 누적 1,954회 원본 실행 로그, 제외한 기능 실험 기록, 제3자 재현용 공식 [Harbor 어댑터](https://github.com/10o0o/agent-harness-lab/blob/main/bench/harbor_baekji_agent.py)는 [10o0o/agent-harness-lab](https://github.com/10o0o/agent-harness-lab)에 공개되어 있습니다.

### 1. 기초 체급과 최소 1턴 프롬프트 고정 비용 (4종 하네스 비교)

동일 조건에서 `--version` 15회 중앙값, `/usr/bin/time -f "%M"` 콜드 최대 RSS, 빈 Git 저장소에 `"Reply with ONLY OK. Do not run any tools."`를 보낸 1턴 실제 입력 토큰을 측정했습니다.

![4종 하네스 기초 체급과 1턴 프롬프트 고정 비용 비교](docs/assets/footprint-prompt-tax.svg)

| 하네스 | 런타임 스택 | 콜드 기동 (중앙값 / p95) | 콜드 최대 RSS | 설치 크기 (주 바이너리) | 외부 런타임 / npm | 1턴 프롬프트 고정 비용 (DeepSeek / GPT-6.2) |
| :--- | :--- | ---: | ---: | ---: | :--- | ---: |
| **baekji** (0.0.7) | Native Rust (ELF) | **1.9 ms** / 2.3 ms | **5.4 MB** | **9.5 MB** (9.5 MB) | 0 / 0 | **1,346** / **1,100** tok (1.00x) |
| opencode (v2.6.7) | Bundled Bun/JS ELF | 49.4 ms / 51.8 ms | 84.4 MB | 258.7 MB (258.7 MB) | 0 / 0 | 5,457 tok (4.05x) / - |
| codex-cli (0.180.0) | Node 런처 + Rust/musl | 80.2 ms / 82.4 ms | 59.1 MB | 416.2 MB (302.7 MB) | 1 (Node) / 1 | - / 12,070 tok (10.97x) |
| dsh (0.4.0-rc.2) | Node.js + npm 트리 | 115.3 ms / 119.0 ms | 77.6 MB | 738.8 MB (0.0 MB) | 1 (Node) / 824 | 5,064 tok (3.76x) / - |

### 2. 모델별 제조사 공식 하네스 정면 비교

공정한 비교를 위해 각 모델의 제조사 공식 CLI 하네스와 직접 비교했습니다. DeepSeek V4.1 Flash는 공식 `@deepseek-ai/dsh`와, GPT-6.2 Sol과 GPT-6.3 Astra는 순정 Codex CLI와 같은 조건에서 측정했습니다.

![비용 대 해결률 파레토 효율 차트](docs/assets/pareto-efficiency.svg)

#### DeepSeek V4.1 Flash (high 추론): baekji vs 공식 `@deepseek-ai/dsh` 0.4.0-rc.2

| 스위트 (위계) | 범위 | baekji 통과 | 공식 dsh 통과 | McNemar p | 순수 실행 시간 격차 | 피크 컨텍스트 격차 | 비용 격차 |
| :--- | :--- | :---: | :---: | :---: | ---: | ---: | ---: |
| **Terminal-Bench 2.1 Verified Full-89** (제1 메인, Harbor 0.32.0) | 무편집 89/89 (178런, `baekji` 0.0.6 `musl`) | **72/89 (80.9%)** | 70/89 (78.7%) | 0.791 | **-16.8%** | **-31.3%** | **-32.6%** |
| **Senior SWE-bench Full-25** (핵심 리포지토리, Verified) | 무편집 25/25 (50런, `baekji` 0.0.4) | **11/25 (44.0%)** | 9/25 (36.0%) | 0.625 | +11.3% | **-15.0%** | **-40.6%** |
| **인간 검수 핵심 합계 (114과제)** | **228런 (프로바이더 100% 일치, HTTP 429 0건)** | **83/114 (72.8%)** | **79/114 (69.3%)** | **0.481** | **-8.2%** | **-24.0%** | **-37.0%** |
| SWE-bench-Live Core-12 (보조 오염 방지 점검) | 미검수 자동 수집 PR 12/12 (24런, `baekji` 0.0.4) | 6/12 (50.0%) | 5/12 (41.7%) | 1.000 | +15.9% | -11.8% | -53.6%* |
| **전체 통합 합계 (126과제)** | **252런 (HTTP 429 0건)** | **89/126 (70.6%)** | **84/126 (66.7%)** | **0.359** | **-7.4%** | **-23.2%** | **-38.3%** |
| L1 반복 신뢰성 (k=3) | 6시나리오 x 3 (36런) | **18/18 (100%)** | 13/18 (5건 HTTP 429 중단) | - | - | **-59.1%** | - |
| L3 3턴 세션 연속성 | 3턴 (6런) | 3/3 (100%) | 3/3 (100%) | - | **-31.3%** | **-35.5%** | **-37.0%** |

*\*Terminal-Bench 2.1 Verified Full-89는 공식 Harbor 0.32.0과 `task.toml` 정식 타임아웃, 대칭 `max_tokens=65536`, 100% OpenCode Go 교차 배치로 측정했습니다. Batch 1(10문항)은 콜드 셋업(`dsh` npm 설치 1,890.3초 vs `baekji` 정적 바이너리 업로드 2.3초)을 그대로 실측했고, Batch 2–9(79문항)는 반복 npm 설치 시간만 빼기 위해 공식 Harbor `--mounts`로 읽기 전용 동결 Node 24 + `dsh` 번들을 마운트했습니다(컨테이너 기본 PATH 오염 0%, 셋업 20.4초 vs 20.1초). 순수 실행 시간은 셋업 시간을 제외한 값입니다. 보조 오염 방지 점검으로 유지한 SWE-bench-Live Core-12에서는 4과제가 일시적 Vercel 전송 오류로 OpenCode Go로 전환되었습니다.*

#### GPT-6.2 Sol과 GPT-6.3 Astra: baekji vs 순정 Codex CLI 0.180.0

| 스위트 | 과제 (런) | baekji 통과 | Codex CLI 통과 | 피크 컨텍스트 격차 | 비용 격차 | 비고 |
| :--- | :---: | :---: | :---: | ---: | ---: | :--- |
| **Terminal-Bench 2.1 Verified Hard-30** (제1 메인, Harbor 0.32.0, 무편집 30/30, GPT-6.2 Sol medium) | 30 (60) | **26/30 (86.7%)** | 25/30 (83.3%) | **-39.1%** | **-7.0%** | McNemar p = 1.000, $3.39 vs $3.64, 실행 +30.9% (Codex `unified_exec` + `code-mode`)* |
| Terminal-Bench 2.1 Hard-30: 상위 모델 1턴 안전 거절 4문항 제외 (실수행 26/30쌍) | 26 (52) | **24/26 (92.3%)** | 23/26 (88.5%) | **-40.6%** | **-11.5%** | 2:2 1턴 거절 제외 (`baekji` 단독 1, `codex` 단독 0), 공동 통과 23/23 피크 **-44.3%**, 비용 **-20.8%** |
| 고난도 변별 9과제 (GPT-6.2 Sol, medium) | 9 (18) | 5/9 (55.6%) | 5/9 (55.6%) | **-42.2%** | **-36.1%** | 공통 통과 구간 비용 -50.2% |
| 풀스택 3계층 자동 검사 (GPT-6.2 Sol, medium) | 4 (8) | 4/4 (100%) | 4/4 (100%) | **-53.7%** | **-28.6%** | 총시간 -7.0%, 스텝 -26.7% |
| Rust 타깃 검증 (GPT-6.2 Sol, medium) | 3 (6) | 3/3 (100%) | 3/3 (100%) | **-56.3%** | **-23.0%** | 고정 오버헤드 56배 축소 |
| L1 행동 마이크로 (GPT-6.2 Sol, k=1 직렬) | 6 (12) | 6/6 (100%) | 6/6 (100%) | **-86.5%** | **-62.2%** | 총시간 -26.7% (95.7s vs 130.7s) |
| L3 3턴 세션 연속성 (`--session` vs `codex exec resume`) | 3턴 (6) | 3/3 (100%) | 3/3 (100%) | **-51.6%** | **-11.0%** | 3턴 피크 24.2k vs 50.0k ($0.231 vs $0.259)* |
| 극한 3과제 (GPT-6.2 Sol, medium) | 3 (6) | 1/3 (33.3%) | 1/3 (33.3%) | **-36.2%** | **-32.5%** | 전 과제 서브테스트 일치 (1/3, 2/7, PASS), torch-pp 비용 -58.2% |
| GPT-6.3 Astra 고난도 4과제 구제 및 중립 xarray (medium, high) | 4 + 1 (18) | medium 0/4, 중립 18/18 | medium 0/4, 중립 18/18 | **-37.9%–-40.0%** | **-27.9%–-38.9%** | 대칭 실측 기준, 스텝 -19.3%–-32.7% |
| GPT-6.3 Astra 극한 장기 추론 (max, 25분) | 1 (2) | 0/1 (2/4) | 0/1 (2/4) | **-54.8%** | **-49.8%** | 32k–35k 추론 토큰, $5.09 vs $10.13, 피크 82.4k vs 182.4k, 스텝 65 vs 132 (-50.8%) |

*\*Terminal-Bench 2.1 Verified Hard-30은 공식 Harbor 0.32.0에서 `-n 1` 과제 단위 직렬 교차로 쿼터와 인프라 오류 0건 완주했습니다(`baekji` 0.0.6 `musl` vs Harbor 내장 `codex` 0.180.0 `musl` 읽기 전용 정적 바이너리와 CA 번들 마운트). 4문항에서 상위 모델 안전정책 1턴 거절이 2:2 대칭(Codex `dna-assembly`, `protein-assembly`; `baekji` `feal-differential-cryptanalysis`, `feal-linear-cryptanalysis`)으로 발생해 무편집 30/30과 실수행 26/30을 나란히 병기했습니다. L3의 `codex exec resume`은 `turn.completed`에 세션 전체 누적 토큰을 출력하므로 최종 3턴 누계 기준으로 비교했습니다. GPT-6.3 Astra 행은 동일 와이어 강도의 대칭 실측만 포함합니다.*

#### Terminal-Bench 4.1 CPU-Only (GPT-6.3 Astra high): Early Prefix Checkpoint (10/63쌍, 진행 중)

문항 쌍당 높은 GPT-6.3 Astra high 추론 토큰 소모로 인해, 개인 단일 구독의 주간 쿼터 한도 안에서 무편집 10쌍 체크포인트(알파벳순 앞 9문항 + 비루트 사전 카나리아 `risk-scorer-replay`, 순정 Harbor 0.32.0 직렬 20런, 인프라와 쿼터 오류 0건)를 우선 공개합니다. 나머지 문항은 쿼터 회복 시 `state.json` 체크포인트(10번 문항 `data-anonymization`)부터 이어서 완주할 예정입니다.

| 범위 | 과제 (런) | baekji 0.0.7 (`musl`) | Codex CLI 0.180.0 (`musl`) | 스텝 격차 | 피크 컨텍스트 격차 | 비용 격차 | 비고 |
| :--- | :---: | :---: | :---: | ---: | ---: | ---: | :--- |
| 무편집 선행 체크포인트 (10/63쌍) | 10 (20) | 6/10 (60.0%) | 7/10 (70.0%) | **-36.8%** | **-33.7%** | **-40.0%** | McNemar p = 1.000, $14.46 vs $24.07, 296 vs 468 st |
| 업스트림 서열 라벨 버그(`atrx-vep-crispr`) 제외 | 9 (18) | **6/9 (66.7%)** | 6/9 (66.7%) | **-38.0%** | **-33.2%** | **-40.6%** | 9/9 전 문항 동률, 공동 통과 6/6 비용 **-44.3%** ($10.76 vs $19.32)* |

*\*업스트림 버그: [harbor-framework/terminal-bench#1646](https://github.com/harbor-framework/terminal-bench/issues/1646), [PR #2852](https://github.com/harbor-framework/terminal-bench/pull/2852). 48시간 실시간 시뮬레이터 `ctr-optimization` (양군 PASS, $2.88 vs $4.73), `skills_dir` 문항 `cumulative-layout-shift` (양군 PASS, $4.22 vs $9.22, -54.2%), 비루트 `USER nobody` `risk-scorer-replay` (양군 PASS, $1.07 vs $1.43)를 포함합니다. 상세 원장: [agent-harness-lab 리포트 35](https://github.com/10o0o/agent-harness-lab/blob/main/docs/research/35-exp39-harbor-tb41-astra-high-canary10-2027.md).*

### 한계와 트레이드오프

인간 검수를 거친 114개 DeepSeek 공개 과제(Terminal-Bench 2.1 Verified Full-89 + Senior SWE-bench Full-25, 228런, 프로바이더 100% 일치, HTTP 429 0건)에서 `baekji`는 824개 npm 패키지로 구성된 DeepSeek 공식 하네스(`dsh`)와 통계적 동률을 기록했습니다(83/114 vs 79/114, McNemar p = 0.481). 동시에 순수 실행 시간은 8.2%(Harbor TB-2.1 Full-89 기준 -16.8%), 평균 피크 컨텍스트는 24.0%(TB-2.1 Full-89 기준 -31.3%), 총비용은 37.0%($3.57 vs $5.67) 줄였습니다. 공식 Harbor Terminal-Bench 2.1 Verified Hard-30(GPT-6.2 Sol medium, 직렬 60런)에서도 무편집 26/30 vs 25/30(2:2 1턴 안전 거절 제외 24/26 vs 23/26, McNemar p = 1.000)으로 동률 우세를 유지하며 피크 컨텍스트를 39.1%–40.6%, API 환산 비용을 7.0%–11.5%(공동 통과 23쌍 기준 -20.8%) 절감했습니다.

트레이드오프와 한계도 그대로 공개합니다. 첫째, 26–126과제 규모에서 1–4문항 통과 차이는 표본 오차 범위 안(p = 0.36–1.00)이므로, 재현 가능한 우위는 정확도보다 비용, 컨텍스트, 실행 효율에 있습니다. 둘째, Senior SWE-bench Full-25에서는 `--max-steps 200`으로 심층 탐색을 허용하면서 통과가 8/25에서 11/25로 올랐지만 실행 시간은 11.3%(15,305.7초 vs 13,745.8초) 늘었습니다. 셋째, Terminal-Bench 2.1 Full-89에서 장기 실행 4문항(`extract-moves-from-video`, `gpt2-codegolf`, `make-doom-for-mips`, `train-fasttext`)은 양군 모두 공식 `task.toml` 타임아웃에 걸렸고, `dsh` 단독 통과 6문항(`gcode-to-text`는 `baekji` 0.0.6 멀티모달 `read` 지원 상태에서도 단발 실패)과 `baekji` 단독 통과 8문항(`db-wal-recovery`, `extract-elf`, `hf-model-inference`, `kv-store-grpc`, `mcmc-sampling-stan`, `raman-fitting`, `regex-chess`, `sanitize-git-repo`)이 갈렸습니다. 넷째, GPT-6.2 Sol 전 구간(TB-2.1 Hard-30, 3턴 L3, 극한 3과제)에서 Codex CLI는 `unified_exec`와 `code-mode` 다중 명령 체이닝으로 벽시계 시간이 17%–27% 빨랐고(Hard-30 무편집 `baekji` +30.9%, 실수행 26/30 +26.2%), `baekji`는 피크 컨텍스트 36%–52%, 비용 7%–33%를 줄였습니다.

이 실측 결과는 UC Berkeley의 [HarnessTax 논문](https://arxiv.org/abs/2612.05657)과 방향이 같습니다. 무거운 프롬프트와 도구 계층, 다중 에이전트 조율은 해결률 향상 없이 2–5배의 고정 비용만 누적시킵니다. 원본 실행 로그, 제외한 기능 실험(백그라운드 자동 검증, 15초 미만 조기 비동기 분리, 자동 `/plan`, 로컬 코드 실행 모드, 자동 3단 모델 승격), 공식 Harbor 재현 스크립트 전체는 [10o0o/agent-harness-lab](https://github.com/10o0o/agent-harness-lab)에서 확인할 수 있습니다.

## 프로바이더 연결

TUI에서 `/connect`를 실행하거나 표준 API 키 환경변수를 설정하면 바로 연결됩니다.

| 프로바이더 | 인증 방식 | 비고 |
| :--- | :--- | :--- |
| `openai-codex` | 공식 PKCE OAuth (`baekji login openai [--device-code]`) | ChatGPT Plus/Pro 공식 허용 PKCE 경로 (`~/.config/baekji/auth.json`, 권한 `0600`) |
| `openai` | `OPENAI_API_KEY` | OpenAI Responses API |
| `anthropic` | `ANTHROPIC_API_KEY` | Anthropic Messages API, 프롬프트 캐싱 지원 |
| `openrouter` | `OPENROUTER_API_KEY` | OpenRouter 멀티모델 게이트웨이 |
| `opencode-go` | `OPENCODE_API_KEY` | OpenAI Chat Completions 와이어 |
| `vercel` | `AI_GATEWAY_API_KEY` | Vercel AI Gateway (Anthropic Messages 캐시 지점) |
| `local` | `BAEKJI_LOCAL_BASE_URL` (기본 `http://127.0.0.1:8080/v1`) | llama.cpp, vLLM, Ollama 등 로컬 OpenAI 호환 서버 |

> `baekji`는 타사 도구(`~/.codex/`, `~/.claude/`, `~/.pi/`)의 인증 파일을 절대 읽거나 추출하지 않습니다. 공식 API 키와 허용된 PKCE OAuth만 사용합니다.

### 커스텀 프로바이더 및 월정액 코딩 플랜

OpenAI 또는 Anthropic 호환 와이어를 제공하는 프로바이더(Z.ai GLM Coding Plan, Kimi For Coding, MiniMax Coding Plan, DeepSeek 직접 API, 사내 게이트웨이 등)는 코드 수정 없이 `~/.config/baekji/harness.yaml`의 `providers:`에 선언해 바로 붙일 수 있습니다.

```yaml
schema_version: 1
providers:
  zai-coding:
    label: "Z.ai GLM Coding Plan"
    wire: openai-completions        # openai-completions | openai-responses | anthropic-messages
    base_url: "https://api.z.ai/api/coding/paas/v4"
    api_key_env: "ZAI_API_KEY"
    models_dev_id: "zai"            # 선택: models.dev에서 모델과 컨텍스트 창 자동 동기화
```

선언 후 TUI에서 `/connect zai-coding`으로 키를 저장하거나 `ZAI_API_KEY`를 export하면 `/model`, 탭 자동완성, `baekji doctor`에 즉시 통합됩니다. YAML에는 비밀 값을 절대 넣지 않도록 `api_key_env` 형식과 `extra_headers` 비밀 헤더 차단을 로드 시점에 검증합니다. 예약된 `openai-codex`를 제외한 빌트인 API 키 프로바이더도 같은 방식으로 URL과 헤더를 오버라이드할 수 있습니다. Z.ai, Kimi, MiniMax, DeepSeek, 사내 프록시 전체 템플릿은 [`examples/harness.yaml`](examples/harness.yaml)을 참고하세요.

## 자주 쓰는 명령어와 단축키

| 명령어 / 단축키 | 하는 일 |
| :--- | :--- |
| `/connect` | API 키 또는 공식 OpenAI PKCE OAuth 연결 |
| `/model` / `/model refresh` | 프로바이더와 모델 전환 (`models.dev` 카탈로그 자동 갱신) |
| `Shift+Tab` / `/thinking` | 현재 모델이 지원하는 추론 강도 순환 |
| `/mode` | 승인 모드 전환 (`suggest`, `auto-edit`, `full-auto`) |
| `@경로[:시작-끝]` | 워크스페이스 파일 또는 줄 범위 안전 첨부 |
| `Alt+V` / `Ctrl+V` / `/paste-image` | 클립보드 이미지를 인라인 `[Image #N]` 토큰으로 첨부 |
| `/undo` / `/rewind` / `Esc Esc` | 직전 파일 변경 되돌리기 또는 대화와 파일 동시 되감기 |
| `/fork` / `/tree` / `/resume` | `.jsonl` 세션 트리 분기 및 이어하기 |
| `/review` | 현재 모델로 읽기전용 diff 리뷰 |
| `/hooks` | 활성 `pre_tool`, `post_edit` 셸 훅 확인 |
| `/permissions [allow\|ask\|deny\|remove\|reset]` | OS 샌드박스 및 `permissions.yaml` 규칙 조회와 편집 (`--local` 저장소별 적용) |
| `/theme dark\|light\|ansi` | 런타임 컬러 테마 전환 (에이전트 스트리밍 중에도 즉시 실행) |
| `Ctrl+O` | 도구 실행 결과 접기 및 펼치기 |
| `!<명령어>` | 로컬 셸 명령 인라인 실행 |

## 선택 설정 (`examples/`)

기본값만으로도 충분히 동작합니다. 멀티 프로바이더 라우팅, 타임아웃, 자동 포맷 훅을 커스터마이징하고 싶을 때만 [`examples/`](examples/) 템플릿을 `~/.config/baekji/`로 복사해 쓰면 됩니다.

- [`examples/harness.yaml`](examples/harness.yaml): 타임아웃, 비동기 bash 기준 시간, 출력 슬라이서, 추론 강도 오버라이드
- [`examples/profiles.yaml`](examples/profiles.yaml): 멀티 프로바이더 프로파일과 HTTP 429 폴백 체인
- [`examples/hooks.yaml`](examples/hooks.yaml): 선택형 0토큰 `pre_tool`, `post_edit` 셸 훅 (저장소별 `.baekji/hooks.yaml`도 지원)
- [`examples/permissions.yaml`](examples/permissions.yaml): 선언적 `allow`, `ask`, `deny` 명령 접두사 규칙 (승인 카드에서 `[a]`를 누르면 자동 저장)
- [`examples/web/`](examples/web/): WSL2 Windows Chrome CDP 래퍼(`bkj-web`), 권한 템플릿, 온디맨드 `web` 스킬
- [`examples/tui/`](examples/tui/): 워크스페이스 격리 `tmux` 기반 대화형 REPL·TUI 제어 래퍼(`bkj-tui`), 권한 템플릿, `tui` 스킬
- [`examples/win/`](examples/win/): Windows 내장 `csc.exe` + UIA 기반 단일 창 관찰·제어 래퍼(`bkj-win`), 권한 템플릿, `win` 스킬

## 워크스페이스 구조

| 크레이트 | 역할 |
| :--- | :--- |
| `crates/baekji-protocol` | 메시지 프로토콜, 설정 스키마, 토큰과 비용 원장, 분기형 `.jsonl` 세션 트리 |
| `crates/baekji-providers` | 3대 네이티브 와이어 클라이언트, PKCE 인증 저장소, 멀티 프로바이더 라우터, HTTP 429 폴백 |
| `crates/baekji-tools` | 4툴(`read`, 인프로세스 `grep`, `bash`, 4단계 `apply_patch`), 시크릿과 파괴적 명령 가드, 출력 슬라이서 |
| `crates/baekji-core` | 에이전트 루프, 15초 무폴링 비동기 bash, 승인 게이트, 턴 체크포인트, 셸 훅, 자동 컴팩션 |
| `crates/baekji` | CLI 진입점(`baekji`)과 `ratatui` TUI |

세부 설계와 크레이트 경계는 [`docs/architecture.md`](docs/architecture.md), 버전별 변경 이력은 [`CHANGELOG.md`](CHANGELOG.md), 설계·벤치마크·샌드박스·TUI 구현 기록은 [백지 개발기 5부작](https://10o0o.inktrim.com/blog/baekji-intro)에서 확인할 수 있습니다.

## 개발 검증

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

이슈 및 PR은 한국어와 영어 모두 환영합니다.

## 라이선스

[MIT](LICENSE)
