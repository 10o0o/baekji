# baekji (백지)

[![CI](https://github.com/10o0o/baekji/actions/workflows/ci.yml/badge.svg)](https://github.com/10o0o/baekji/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/baekji.svg)](https://crates.io/crates/baekji)
[![GitHub Release](https://img.shields.io/github/v/release/10o0o/baekji)](https://github.com/10o0o/baekji/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

**[English](README.md)** | **한국어**

> **Simple is best.**
> 꼭 필요한 4개의 도구와 1k 미만 프롬프트만 남긴 백지 같은 Rust 코딩 에이전트입니다.

[빠른 시작](#빠른-시작) | [왜 baekji인가요?](#왜-baekji인가요) | [벤치마크](#벤치마크) | [프로바이더 연결](#프로바이더-연결) | [명령어와 단축키](#자주-쓰는-명령어와-단축키) | [선택 설정](#선택-설정-examples) | [아키텍처](docs/architecture.md)

![baekji 대화형 TUI 데모](docs/assets/demo.gif)

*편집 없는 1배속 실제 실행 녹화 (`opencode-go/deepseek-v4.1-flash#high`: 19.3초, 4스텝, 78% 캐시, $0.0021).*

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

`baekji`는 반대 방향을 택했습니다. **Simple is best.** 켜자마자 바로 반응하고, 컨텍스트를 아끼며, 모델과 직접 통신해 작업 흐름을 방해하지 않습니다.

- **핵심 도구 4종:** `read`(중복 읽기 방지, 심볼 아웃라인, 이미지 읽기 및 비전 폴백), 인프로세스 `grep`(`ripgrep`), `bash`(즉시 `stdin` EOF, `&` 백그라운드 유지, 15초 자동 비동기 전환, 통과 테스트 출력 축약), 4단계 유연 매칭 `apply_patch`만 남겼습니다.
- **공식 API 직접 연결:** 중간 래퍼 없이 OpenAI Responses(WebSocket, SSE 폴백, Codex Lark Grammar), OpenAI Chat Completions(`reasoning_content` 유지), Anthropic Messages(프롬프트 캐싱)에 직접 연결합니다.
- **터미널 중심 TUI:** 종료 시 원래 화면 복원, 스크롤 잠금 마우스 휠과 클릭·드래그 자동 복사, 실시간 마크다운 표 렌더링, 클립보드 이미지 붙여넣기(`Alt+V` / `Ctrl+V`), 대화형 `/permissions`·`ask_user` 카드, OS 샌드박스 `auto-edit`, `/undo`·`/rewind`, 분기 가능한 `.jsonl` 세션, 토큰 소모 없는 선택형 셸 훅을 제공합니다.
- **의도적으로 뺀 기능:** 무거운 플러그인 런타임, 수천 토큰짜리 시스템 프롬프트, Node.js·Python 의존성, 타사 도구 인증 파일 접근은 넣지 않았습니다.

## 벤치마크

- **컨테이너 스위트:** 공식 Harbor 0.32.0(`harbor run`)과 공식 `task.toml` 타임아웃·리소스 규격 그대로 실행했습니다.
- **리포지토리·기본 동작 스위트:** 같은 Linux `x86_64` 호스트의 격리 `bwrap`·Docker 환경에서 외부 벤치마크와 GitHub 접근을 막고 자동 테스트로 채점했습니다.
- **원본 공개:** 누적 1,954회 실행 로그, 제외한 기능 실험 기록, 공식 [Harbor 어댑터](https://github.com/10o0o/agent-harness-lab/blob/main/bench/harbor_baekji_agent.py) 전체는 [10o0o/agent-harness-lab](https://github.com/10o0o/agent-harness-lab)에 공개했습니다.

### 1. 기초 체급과 1턴 기본 프롬프트 토큰 (4종 하네스 비교)

같은 조건에서 `--version` 15회 중앙값, `/usr/bin/time -f "%M"` 콜드 실행 최대 메모리(RSS), 빈 Git 저장소에 `"Reply with ONLY OK. Do not run any tools."`를 보낸 1턴 실제 입력 토큰을 측정했습니다.

![4종 하네스 기초 체급과 1턴 프롬프트 고정 비용 비교](docs/assets/footprint-prompt-tax.svg)

| 하네스 | 런타임 스택 | 콜드 스타트 (중앙값 / p95) | 최대 메모리 (RSS) | 설치 용량 (바이너리) | 외부 런타임 / npm | 1턴 기본 프롬프트 (DeepSeek / GPT-6.2) |
| :--- | :--- | ---: | ---: | ---: | :--- | ---: |
| **baekji** (0.0.7) | Native Rust (ELF) | **1.9 ms** / 2.3 ms | **5.4 MB** | **9.5 MB** (9.5 MB) | 0 / 0 | **1,346** / **1,100** tok (1.00x) |
| opencode (v2.6.7) | Bundled Bun/JS ELF | 49.4 ms / 51.8 ms | 84.4 MB | 258.7 MB (258.7 MB) | 0 / 0 | 5,457 tok (4.05x) / - |
| codex-cli (0.180.0) | Node 런처 + Rust/musl | 80.2 ms / 82.4 ms | 59.1 MB | 416.2 MB (302.7 MB) | 1 (Node) / 1 | - / 12,070 tok (10.97x) |
| dsh (0.4.0-rc.2) | Node.js + npm 트리 | 115.3 ms / 119.0 ms | 77.6 MB | 738.8 MB (0.0 MB) | 1 (Node) / 824 | 5,064 tok (3.76x) / - |

### 2. 모델별 제조사 공식 하네스 정면 비교

공정한 비교를 위해 각 모델의 제조사 공식 CLI 하네스와 직접 비교했습니다. DeepSeek V4.1 Flash는 공식 `@deepseek-ai/dsh`와, GPT-6.2 Sol과 GPT-6.3 Astra는 순정 Codex CLI와 같은 조건에서 측정했습니다.

![비용 대 해결률 파레토 효율 차트](docs/assets/pareto-efficiency.svg)

#### DeepSeek V4.1 Flash (high 추론): baekji vs 공식 `@deepseek-ai/dsh` 0.4.0-rc.2

| 스위트 (구분) | 범위 | baekji 통과 | 공식 dsh 통과 | McNemar p | 실행 시간 차이 | 피크 컨텍스트 차이 | 비용 차이 |
| :--- | :--- | :---: | :---: | :---: | ---: | ---: | ---: |
| **Terminal-Bench 2.1 Verified Full-89** (메인, Harbor 0.32.0) | 전체 89/89 (178런, `baekji` 0.0.6 `musl`) | **72/89 (80.9%)** | 70/89 (78.7%) | 0.791 | **-16.8%** | **-31.3%** | **-32.6%** |
| **Senior SWE-bench Full-25** (핵심 리포지토리) | 전체 25/25 (50런, `baekji` 0.0.4) | **11/25 (44.0%)** | 9/25 (36.0%) | 0.625 | +11.3% | **-15.0%** | **-40.6%** |
| **검증된 핵심 과제 합계 (114과제)** | **228런 (프로바이더 100% 일치)** | **83/114 (72.8%)** | **79/114 (69.3%)** | **0.481** | **-8.2%** | **-24.0%** | **-37.0%** |
| SWE-bench-Live Core-12 (보조 점검, 최신 PR) | 자동 수집 PR 12/12 (24런, `baekji` 0.0.4) | 6/12 (50.0%) | 5/12 (41.7%) | 1.000 | +15.9% | -11.8% | -53.6%* |
| **전체 합계 (126과제)** | **252런** | **89/126 (70.6%)** | **84/126 (66.7%)** | **0.359** | **-7.4%** | **-23.2%** | **-38.3%** |
| L1 3회 반복 안정성 (k=3) | 6시나리오 x 3 (36런) | **18/18 (100%)** | 13/18 (5건 HTTP 429 중단) | - | - | **-59.1%** | - |
| L3 3턴 연속 대화 | 3턴 (6런) | 3/3 (100%) | 3/3 (100%) | - | **-31.3%** | **-35.5%** | **-37.0%** |

<details>
<summary>측정 조건 및 참고 사항 (DeepSeek / Harbor TB-2.1 · SWE-bench-Live)</summary>

- **TB-2.1 Full-89 실행 조건:** 공식 Harbor 0.32.0, `task.toml` 정식 타임아웃, 동일한 `max_tokens=65536`, 100% OpenCode Go 교차 배치로 측정했습니다.
- **컨테이너 셋업 분리:** Batch 1(10문항)은 콜드 셋업(`dsh` npm 설치 `1,890.3초` vs `baekji` 정적 바이너리 업로드 `2.3초`)을 그대로 측정했고, Batch 2–9(79문항)는 반복 npm 설치 시간만 빼려고 공식 Harbor `--mounts`로 고정된 Node 24 + `dsh` 번들을 읽기 전용 마운트했습니다(PATH 오염 0%, 셋업 `20.4초` vs `20.1초`). 표의 실행 시간은 셋업을 제외한 순수 풀이 시간입니다.
- **SWE-bench-Live Core-12:** 보조 점검으로 유지했으며, 4과제가 일시적 Vercel 전송 오류로 OpenCode Go로 전환되었습니다.

</details>

#### GPT-6.2 Sol과 GPT-6.3 Astra: baekji vs 순정 Codex CLI 0.180.0

| 스위트 | 과제 (런) | baekji 통과 | Codex CLI 통과 | 피크 컨텍스트 차이 | 비용 차이 | 비고 |
| :--- | :---: | :---: | :---: | ---: | ---: | :--- |
| **Terminal-Bench 2.1 Verified Hard-30** (메인, Harbor 0.32.0, 전체 30/30, GPT-6.2 Sol medium) | 30 (60) | **26/30 (86.7%)** | 25/30 (83.3%) | **-39.1%** | **-7.0%** | McNemar p = 1.000, $3.39 vs $3.64, 실행 +30.9% (Codex `unified_exec` + `code-mode`)* |
| Terminal-Bench 2.1 Hard-30: 1턴 안전 거절 4문항 제외 (실제 풀이 26/30쌍) | 26 (52) | **24/26 (92.3%)** | 23/26 (88.5%) | **-40.6%** | **-11.5%** | 2:2 1턴 거절 제외 (`baekji` 단독 1, `codex` 단독 0), 공동 통과 23/23 피크 **-44.3%**, 비용 **-20.8%** |
| 고난도 9과제 (GPT-6.2 Sol, medium) | 9 (18) | 5/9 (55.6%) | 5/9 (55.6%) | **-42.2%** | **-36.1%** | 공통 통과 구간 비용 -50.2% |
| 풀스택 3계층 자동 검사 (GPT-6.2 Sol, medium) | 4 (8) | 4/4 (100%) | 4/4 (100%) | **-53.7%** | **-28.6%** | 총시간 -7.0%, 스텝 -26.7% |
| Rust 타깃 검증 (GPT-6.2 Sol, medium) | 3 (6) | 3/3 (100%) | 3/3 (100%) | **-56.3%** | **-23.0%** | 기본 실행 오버헤드 56배 축소 |
| L1 기본 동작 검사 (GPT-6.2 Sol, k=1 직렬) | 6 (12) | 6/6 (100%) | 6/6 (100%) | **-86.5%** | **-62.2%** | 총시간 -26.7% (95.7s vs 130.7s) |
| L3 3턴 연속 대화 (`--session` vs `codex exec resume`) | 3턴 (6) | 3/3 (100%) | 3/3 (100%) | **-51.6%** | **-11.0%** | 3턴 피크 24.2k vs 50.0k ($0.231 vs $0.259)* |
| 극한 3과제 (GPT-6.2 Sol, medium) | 3 (6) | 1/3 (33.3%) | 1/3 (33.3%) | **-36.2%** | **-32.5%** | 세부 테스트 결과 일치 (1/3, 2/7, PASS), torch-pp 비용 -58.2% |
| GPT-6.3 Astra 고난도 4과제와 중립 xarray (medium, high) | 4 + 1 (18) | medium 0/4, 중립 18/18 | medium 0/4, 중립 18/18 | **-37.9%–-40.0%** | **-27.9%–-38.9%** | 같은 조건 비교 기준, 스텝 -19.3%–-32.7% |
| GPT-6.3 Astra 극한 장기 추론 (max, 25분) | 1 (2) | 0/1 (2/4) | 0/1 (2/4) | **-54.8%** | **-49.8%** | 32k–35k 추론 토큰, $5.09 vs $10.13, 피크 82.4k vs 182.4k, 스텝 65 vs 132 (-50.8%) |

<details>
<summary>측정 조건 및 참고 사항 (Codex CLI / Harbor TB-2.1 Hard-30 · L3)</summary>

- **TB-2.1 Hard-30 실행 조건:** 공식 Harbor 0.32.0에서 `-n 1` 과제 단위 직렬 교차로 실행했습니다(`baekji` 0.0.6 `musl` vs Harbor 내장 `codex` 0.180.0 `musl` 정적 바이너리와 CA 번들 읽기 전용 마운트).
- **1턴 모델 안전 거절 (2:2):** 양쪽에서 2건씩 1턴 거절이 발생해(Codex `dna-assembly`, `protein-assembly`; `baekji` `feal-differential-cryptanalysis`, `feal-linear-cryptanalysis`) 전체 `30/30`과 실제 풀이 `26/30`을 나란히 표기했습니다.
- **L3 토큰 집계:** `codex exec resume`은 `turn.completed`에 세션 전체 누적 토큰을 출력하므로 최종 3턴 누계 기준으로 비교했습니다.
- **GPT-6.3 Astra:** 동일한 API·추론 강도 조건에서 비교한 결과만 포함합니다.

</details>

#### Terminal-Bench 4.1 CPU-Only (GPT-6.3 Astra high): 초반 10쌍 체크포인트 (10/63쌍, 진행 중)

단일 개인 구독의 주간 한도 안에서 먼저 마친 앞 10쌍(알파벳순 1–9번 문항 + 비루트 검증 문항 `risk-scorer-replay`, 순정 Harbor 0.32.0 직렬 20런)의 무편집 중간 결과입니다. 나머지 문항은 한도 회복 후 `state.json`(10번 `data-anonymization`)부터 이어서 진행합니다.

| 범위 | 과제 (런) | baekji 0.0.7 (`musl`) | Codex CLI 0.180.0 (`musl`) | 스텝 차이 | 피크 컨텍스트 차이 | 비용 차이 | 비고 |
| :--- | :---: | :---: | :---: | ---: | ---: | ---: | :--- |
| 전체 선행 체크포인트 (10/63쌍) | 10 (20) | 6/10 (60.0%) | 7/10 (70.0%) | **-36.8%** | **-33.7%** | **-40.0%** | McNemar p = 1.000, $14.46 vs $24.07, 296 vs 468 st |
| 업스트림 서열 라벨 버그(`atrx-vep-crispr`) 제외 | 9 (18) | **6/9 (66.7%)** | 6/9 (66.7%) | **-38.0%** | **-33.2%** | **-40.6%** | 9/9 전 문항 동률, 공동 통과 6/6 비용 **-44.3%** ($10.76 vs $19.32)* |

<details>
<summary>참고 사항 및 업스트림 버그 (TB-4.1 Canary-10)</summary>

- **업스트림 버그 (`atrx-vep-crispr`):** [harbor-framework/terminal-bench#1646](https://github.com/harbor-framework/terminal-bench/issues/1646), [PR #2852](https://github.com/harbor-framework/terminal-bench/pull/2852).
- **주요 공동 통과 문항:** 48시간 실시간 시뮬레이터 `ctr-optimization`(`$2.88` vs `$4.73`), `skills_dir` 문항 `cumulative-layout-shift`(`$4.22` vs `$9.22`, `-54.2%`), 비루트 `USER nobody` `risk-scorer-replay`(`$1.07` vs `$1.43`).
- **상세 기록:** [agent-harness-lab 리포트 35](https://github.com/10o0o/agent-harness-lab/blob/main/docs/research/35-exp39-harbor-tb41-astra-high-canary10-2027.md).

</details>

### 한계와 트레이드오프

**핵심 요약**

- **vs. DeepSeek 공식 `dsh` (검증 114과제, 228런):** 824개 npm 패키지 기반 공식 하네스와 통계적 동률(`83/114` vs `79/114`, McNemar `p = 0.481`)을 유지하며 실행 시간 **8.2%**(TB-2.1 Full-89 `16.8%`), 평균 피크 컨텍스트 **24.0%**(TB-2.1 `31.3%`), 총비용 **37.0%**(`$3.57` vs `$5.67`)를 줄였습니다.
- **vs. Codex CLI on TB-2.1 Hard-30 (GPT-6.2 Sol medium, 60런):** 전체 `26/30` vs `25/30`(2:2 1턴 안전 거절 제외 `24/26` vs `23/26`, `p = 1.000`) 동률에서 피크 컨텍스트 **39.1%–40.6%**, API 환산 비용 **7.0%–11.5%**(공동 통과 23쌍 **20.8%**)를 절감했습니다.

**아쉬운 점과 한계**

- **정확도 우위가 아닌 효율 이점:** 26–126과제 규모에서 1–4문항 차이는 표본 오차 범위 안(`p = 0.36–1.00`)입니다. 재현 가능한 장점은 정답률보다 체급·컨텍스트·비용 효율에 있습니다.
- **탐색 스텝과 실행 시간의 교환 (`Senior SWE-bench Full-25`):** `--max-steps 200`으로 탐색 여유를 늘려 통과 수는 `8/25`에서 `11/25`로 올랐지만, 실행 시간은 `+11.3%`(`15,305.7초` vs `13,745.8초`) 길어졌습니다.
- **장기 과제 타임아웃과 단독 통과 분기 (`TB-2.1 Full-89`):** 장기 실행 4문항(`extract-moves-from-video`, `gpt2-codegolf`, `make-doom-for-mips`, `train-fasttext`)은 두 하네스 모두 공식 `task.toml` 타임아웃에 걸렸습니다. 단독 통과는 `baekji` 8문항(`db-wal-recovery`, `extract-elf`, `hf-model-inference`, `kv-store-grpc`, `mcmc-sampling-stan`, `raman-fitting`, `regex-chess`, `sanitize-git-repo`)과 `dsh` 6문항(`gcode-to-text`는 `baekji` 0.0.6 이미지 읽기 지원 상태에서도 1회 실행 실패)으로 갈렸습니다.
- **Codex CLI 대비 실행 속도 (`GPT-6.2 Sol`):** TB-2.1 Hard-30, 3턴 L3, 극한 3과제 전 구간에서 Codex CLI가 `unified_exec`·`code-mode` 묶음 실행 덕분에 **17%–27% 더 빨랐습니다**(Hard-30 전체 기준 `baekji` `+30.9%`, 실제 풀이 `26/30` 기준 `+26.2%`). 반면 `baekji`는 피크 컨텍스트 **36%–52%**, 비용 **7%–33%**를 줄였습니다.

> 이 결과는 UC Berkeley의 [HarnessTax 논문](https://arxiv.org/abs/2612.05657)과 같은 방향입니다. 무거운 프롬프트와 도구 계층, 다중 에이전트 조율은 해결률 향상 없이 2–5배의 고정 비용만 늘립니다. 원본 로그, Harbor 재현 스크립트, 제외한 기능 실험(백그라운드 자동 검증, 15초 미만 조기 전환, 자동 `/plan`, 로컬 코드 실행 모드, 자동 3단 모델 승격) 전체는 [10o0o/agent-harness-lab](https://github.com/10o0o/agent-harness-lab)에 공개했습니다.

## 프로바이더 연결

TUI에서 `/connect`를 실행하거나 표준 API 키 환경변수를 설정하면 바로 연결됩니다.

| 프로바이더 | 인증 방식 | 비고 |
| :--- | :--- | :--- |
| `openai-codex` | 공식 PKCE OAuth (`baekji login openai [--device-code]`) | ChatGPT Plus/Pro 공식 PKCE OAuth (`~/.config/baekji/auth.json`, 권한 `0600`) |
| `openai` | `OPENAI_API_KEY` | OpenAI Responses API |
| `anthropic` | `ANTHROPIC_API_KEY` | Anthropic Messages API, 프롬프트 캐싱 지원 |
| `openrouter` | `OPENROUTER_API_KEY` | OpenRouter 멀티모델 게이트웨이 |
| `opencode-go` | `OPENCODE_API_KEY` | OpenAI Chat Completions API |
| `vercel` | `AI_GATEWAY_API_KEY` | Vercel AI Gateway (Anthropic Messages 프롬프트 캐싱) |
| `local` | `BAEKJI_LOCAL_BASE_URL` (기본 `http://127.0.0.1:8080/v1`) | llama.cpp, vLLM, Ollama 등 로컬 OpenAI 호환 서버 |

> `baekji`는 타사 도구(`~/.codex/`, `~/.claude/`, `~/.pi/`)의 인증 파일을 절대 읽거나 추출하지 않습니다. 공식 API 키와 PKCE OAuth만 사용합니다.

### 커스텀 프로바이더 및 월정액 코딩 플랜

Z.ai GLM Coding Plan, Kimi For Coding, MiniMax Coding Plan, DeepSeek 공식 API, 사내 게이트웨이 같은 커스텀 프로바이더도 코드 수정 없이 `~/.config/baekji/harness.yaml`의 `providers:`에 추가해 바로 쓸 수 있습니다.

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

- **연결 및 자동 반영:** TUI에서 `/connect zai-coding`으로 키를 등록하거나 `ZAI_API_KEY`를 설정하면 바로 쓸 수 있습니다. 추가한 프로바이더는 `/model`, 탭 자동완성, `baekji doctor`에 자동 반영됩니다.
- **시크릿 보호:** YAML에 실제 키가 실수로 들어가지 않도록 로드 시 `api_key_env` 형식과 비밀 헤더(`extra_headers`)를 자동 차단합니다.
- **기본 프로바이더 덮어쓰기 및 예시:** `openai-codex`를 제외한 기본 API 키 프로바이더도 같은 방식으로 URL·헤더를 바꿀 수 있습니다. Z.ai, Kimi, MiniMax, DeepSeek, 사내 프록시 템플릿은 [`examples/harness.yaml`](examples/harness.yaml)을 참고하세요.

## 자주 쓰는 명령어와 단축키

| 명령어 / 단축키 | 하는 일 |
| :--- | :--- |
| `/connect` | API 키 또는 공식 OpenAI PKCE OAuth 연결 |
| `/model` / `/model refresh` | 프로바이더와 모델 전환 (`models.dev` 카탈로그 자동 갱신) |
| `Shift+Tab` / `/thinking` | 현재 모델의 추론 강도 변경 |
| `/mode` | 승인 모드 전환 (`suggest`, `auto-edit`, `full-auto`) |
| `@경로[:시작-끝]` | 프로젝트 파일이나 특정 줄 범위 첨부 |
| `Alt+V` / `Ctrl+V` / `/paste-image` | 클립보드 이미지 바로 붙여넣기 (`[Image #N]`) |
| `/undo` / `/rewind` / `Esc Esc` | 직전 파일 변경 되돌리기 또는 대화와 파일 동시 되감기 |
| `/new` / `/fork` / `/tree` / `/resume` | 새 세션 시작, 대화 분기, 이전 세션 이어하기 (모델과 추론 강도 자동 복원) |
| `/context` | 로드된 `AGENTS.md` 지침 계층과 현재 컨텍스트 예산 확인 |
| `/review` | 현재 변경 사항(`diff`) 코드 리뷰 (읽기 전용) |
| `/hooks` | 적용 중인 `pre_tool`, `post_edit` 셸 훅 확인 |
| `/permissions [allow\|ask\|deny\|remove\|reset]` | OS 샌드박스와 `permissions.yaml` 권한 규칙 확인 및 수정 (`--local`로 저장소별 설정) |
| `/theme dark\|light\|ansi` | 화면 테마 변경 (응답 스트리밍 중에도 바로 적용) |
| `Ctrl+O` | 도구 실행 결과 접기/펼치기 |
| `!<명령어>` | 터미널에서 로컬 셸 명령 바로 실행 |

## 선택 설정 (`examples/`)

기본값만으로도 충분히 동작합니다. 멀티 프로바이더 라우팅, 타임아웃, 자동 포맷 훅을 직접 설정하고 싶을 때만 [`examples/`](examples/) 예시 파일을 `~/.config/baekji/`로 복사해 쓰면 됩니다.

- [`examples/harness.yaml`](examples/harness.yaml): 타임아웃, 백그라운드 bash 전환 시간, 긴 출력 축약, 추론 강도 기본값
- [`examples/profiles.yaml`](examples/profiles.yaml): 멀티 프로바이더 프로파일과 HTTP 429 자동 전환
- [`examples/hooks.yaml`](examples/hooks.yaml): 토큰을 쓰지 않는 `pre_tool`, `post_edit` 셸 훅 (저장소별 `.baekji/hooks.yaml` 지원)
- [`examples/permissions.yaml`](examples/permissions.yaml): `allow`, `ask`, `deny` 명령어 권한 규칙 (승인 창에서 `[a]`를 누르면 자동 저장)
- [`examples/web/`](examples/web/): WSL2 Windows Chrome 제어 래퍼(`bkj-web`), 권한 예시, `web` 스킬
- [`examples/tui/`](examples/tui/): 격리된 `tmux` 세션으로 REPL과 TUI 앱을 제어하는 래퍼(`bkj-tui`), 권한 예시, `tui` 스킬
- [`examples/win/`](examples/win/): Windows 내장 `csc.exe`와 UIA로 단일 창을 제어하는 래퍼(`bkj-win`), 권한 예시, `win` 스킬

## 워크스페이스 구조

| 크레이트 | 역할 |
| :--- | :--- |
| `crates/baekji-protocol` | 메시지 형식, 설정 스키마, 토큰과 비용 집계, 분기 가능한 `.jsonl` 세션 |
| `crates/baekji-providers` | OpenAI, Anthropic 공식 API 클라이언트, PKCE 인증 저장소, 멀티 프로바이더 라우터, HTTP 429 폴백 |
| `crates/baekji-tools` | 핵심 도구 4종(`read`, 인프로세스 `grep`, `bash`, 4단계 `apply_patch`), 시크릿과 위험 명령 차단, 긴 출력 축약 |
| `crates/baekji-core` | 에이전트 루프, 15초 자동 백그라운드 bash, 실행 승인, 되돌리기 체크포인트, 셸 훅, 자동 컨텍스트 압축 |
| `crates/baekji` | CLI 진입점(`baekji`)과 `ratatui` TUI |

설계 개요는 [`docs/architecture.md`](docs/architecture.md), 버전별 변경 내역은 [`CHANGELOG.md`](CHANGELOG.md), 전체 개발 과정과 벤치마크 기록은 [백지 개발기 5부작](https://10o0o.inktrim.com/blog/baekji-intro)에서 볼 수 있습니다.

## 개발 검증

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

이슈 및 PR은 한국어와 영어 모두 환영합니다.

## 라이선스

[MIT](LICENSE)
