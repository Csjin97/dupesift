---
name: match-bench
description: scaled_match_bench로 매칭 시간(cold·steady·증분·추가·삭제)과 WAL 포함 DB 크기를 같은 조건에서 재고 변경 전후를 비교한다. 매칭·색인·DB 구조 변경의 속도 판단, 기준선 재측정, "벤치 돌려줘" 요청에 쓴다. 정확도는 eval-corpus를 쓴다.
argument-hint: "<이름> <벌 수> [BENCH_ADD_COPIES=k] [BENCH_ADD_BATCHES=n]"
---

도구 설명은 `docs/commands.md`의 `scaled_match_bench` 문단이 정본이다. 무거운 작업이므로 다른 cargo 실행과 겹치지 않게 하나씩, 낮은 우선순위로 돈다.

## 측정 창은 단독으로

같은 PC에서 다른 빌드나 벤치가 돌면 둘 다 시간이 틀어진다. 훅(`guard-heavy-build`)은 벤치·평가 실행 파일을 직접 띄우는 명령과 그 실행 중의 빌드를 막지만, 감시는 실행 파일 이름으로 한다. 비교용 복사본은 **이름을 바꾸지 말고** 폴더를 나눈다(`.../main/scaled_match_bench.exe`, `.../change/scaled_match_bench.exe`). 스크립트로 여러 회차를 돌리면 회차마다 직전에 `tasklist`로 cargo·rustc·다른 벤치가 없는지 확인하고, 끝났을 때 겹친 프로세스가 있었으면 그 회차를 버린다.

## 같은 조건 고정

비교하는 두 실행은 다음을 같게 한다. 하나라도 다르면 비교하지 않는다.

- 입력: eval-corpus로 만든 기준 평가 DB `data/eval/<기준 RunId>/dupesift.db*`(WAL 포함)의 **사본**. `data/eval`은 git에 없는 로컬 결과이므로 쓴 RunId를 보고에 적는다. 도구가 migration·쓰기를 하므로 원본을 지정하지 않는다.
- 로그 수준: `RUST_LOG=dupesift_matcher=info,dupesift_daemon=info`. DEBUG는 시간을 부풀린다.
- 벌 수(벌당 파일 수는 도구가 입력 DB에서 읽어 출력한 source 수, 기준선 DB는 140개)와 `BENCH_ADD_COPIES`·`BENCH_ADD_BATCHES`, 빌드 프로필(`--release`), 스레드 수(로그에 남은 값을 기록).
- 같은 PC 상태. 다른 무거운 작업이 돌던 실행은 버린다.

## 실행

```powershell
$env:CARGO_BUILD_JOBS = '2'
$p = Start-Process cargo -ArgumentList 'build','-p','dupesift-membench','--release','--bin','scaled_match_bench' -NoNewWindow -PassThru
$p.PriorityClass = 'BelowNormal'; $p.WaitForExit()
New-Item -ItemType Directory -Force test-results/_tmp/benchdb | Out-Null
Copy-Item data/eval/<기준 RunId>/dupesift.db* test-results/_tmp/benchdb/
$env:RUST_LOG = 'dupesift_matcher=info,dupesift_daemon=info'; $env:NO_COLOR = '1'
$p = Start-Process target/release/scaled_match_bench.exe -NoNewWindow -PassThru `
  -ArgumentList 'test-results/_tmp/benchdb/dupesift.db','data/eval/bench-<이름>-<벌>','<벌>' `
  -RedirectStandardOutput data/eval/bench-<이름>-<벌>.out -RedirectStandardError data/eval/bench-<이름>-<벌>.err
$p.PriorityClass = 'BelowNormal'; $p.WaitForExit()
Remove-Item -Recurse -Force test-results/_tmp/benchdb   # 실행 뒤 사본 정리(C: 임시 폴더 사용 금지)
```

로그(tracing)는 표준 출력이라 `.out`에, panic·오류는 `.err`에 남는다. 최종 파일 수는 (벌 수 + `BENCH_ADD_COPIES`) × source 수다. 아래 수치는 source 140개 기준선 DB일 때다. 기본 입력 세트는 cold 8·16·32벌(1,120·2,240·4,480개), 2벌 + `BENCH_ADD_COPIES=14 BENCH_ADD_BATCHES=7`(280 뒤 280개씩 7회), 8벌 + `BENCH_ADD_COPIES=8`(1,120+1,120)이다.

## 결과 읽기

- `data/eval/bench-<이름>-<벌>/bench.json`: 파일 수, 단계별 ms, WAL 포함 DB 크기.
- 단계 분해(whole 스캔·쓰기, partial LSH·재탐색, ranking)는 `.out`의 "match pass timings" 줄에서 본다.
- 결과(묶음·후보 쌍·edge)가 바뀌는 변경이면 시간 비교 전에 동등성(`cargo test -p dupesift-matcher --test it -- partial_history::`, `partial_replay_check`)이나 eval-corpus 채점을 먼저 확인한다.
- 개선 폭이 반복 측정 차이보다 작으면 채택 근거로 쓰지 않는다. 의심되면 순서를 바꿔 다시 잰다.

## 보고

커밋 메시지에 다음 형식으로 남긴다. 효과가 없거나 나빠진 시도는 `docs/rejected-attempts.md`에 수치와 함께 적는다.

```
scaled_match_bench <벌>벌(<파일 수>개), INFO, <스레드>스레드, <기준 RunId> 사본
cold: <전> → <후>초 (whole 스캔 a/쓰기 b, partial LSH c/재탐색 d)
280×7 누적: <전> → <후>초 / DB(WAL 포함): <전> → <후> MB
결과 동일성: <확인 방법과 결과>
```
