---
name: ui-check
description: dupesift 웹 UI(app/src) 변경 후 타입·단위 테스트, DESIGN.md 규칙(색 토큰·평상시 빨강 금지·모노스페이스·모서리 반경·접근성), 데스크톱·모바일 화면 흐름을 검증한다. UI 컴포넌트·라우트·스타일을 고치거나 화면 검증을 요청받았을 때 쓴다.
---

기준 문서는 저장소 루트의 `DESIGN.md`와 `docs/conventions.md`의 "TypeScript·Svelte·UI" 절이다.

로컬 Svelte MCP가 연결되어 있으면 변경한 컴포넌트에 svelte-autofixer를 사용해 제안을 검토한다. Playwright CLI가 있으면 합성 데이터로 로컬 UI 재현에 사용하고 세션을 닫은 뒤 자동 테스트를 실행한다. 두 도구 모두 아래 필수 검증을 대체하지 않는다.

## 1. 정적 체크리스트 (`DESIGN.md` 대조)

바뀐 `.svelte`·`.css`·`.ts` 파일에서 다음을 먼저 확인한다:

1. **색 토큰**: 컴포넌트에 hex/rgb 색 값을 직접 쓰지 않고 `app/src/tokens.css`의 토큰만 썼는가?
2. **평상시 빨강 금지**: 정상·선택·추천 상태에 `--color-primary`나 `--color-warning-*`(`-bg`·`-fill`·`-border`·`-icon`·`-text`) 테두리·배경을 쓰지 않았는가? (실패 카운터 ≥ 1, 영구 삭제 경고 등 실제 경보에만 사용)
3. **타이포 위계와 수치**: 진행률·카운터·용량·속도·시각·해상도·비트레이트 같은 수치에 `--font-mono`와 `tabular-nums`를 적용했는가? 기능 텍스트가 11px 이상인가?
4. **레이아웃과 모서리**: 그림자 대신 1px 경계선(`--color-hairline`)을 쓰고, 카드·패널·모달의 둥근 모서리(`--radius-lg` 이상)를 유지했는가?
5. **상태·설정 경계**: 화면 전용 취향(갱신 주기·접힘·탭)은 `localStorage`에, 데몬 설정은 `app/src/lib/data/settings.ts`의 직렬 쓰기 큐를 거치는가? 비동기 응답이 도착했을 때 화면 조건(탭·선택 그룹·요청 ID)이 바뀌었으면 버리는가?
6. **접근성**: 색만으로 상태를 전달하지 않고 라벨·아이콘을 함께 두었는가? `<dl>` 안에서만 `<dt>`/`<dd>`를 썼는가?

## 2. 타입·단위·토큰 테스트

```powershell
npm --prefix app run check
npm --prefix app test
```

UI 변경을 병합하기 전에는 e2e 단계도 돌린다(접근성·URL 상태·시각 회귀 포함). 타입·단위 테스트만으로는 화면 흐름이 깨진 것을 잡지 못한다:

```powershell
./scripts/dev-env.ps1 test -Stage t8-ui-e2e
```

화면을 의도적으로 바꿨다면 `npm --prefix app run e2e -- e2e/visual.spec.ts --update-snapshots=all`로(기본값은 허용 오차 안의 변경을 갱신하지 않는다) 기준 스크린샷을 갱신하고, 바뀐 이미지를 직접 확인한 뒤 함께 커밋한다.

- `tokens.test.ts`를 포함해 실행된 테스트 수가 0이 아닌지 확인한다.

## 3. 접근성 자동 검사 (axe, WCAG 2 A·AA)

```powershell
npm --prefix app run e2e -- e2e/a11y.spec.ts
```

- 주요 라우트를 데스크톱(`1280×800`)·폰(`390×844`) 폭에서 `@axe-core/playwright`로 검사한다. 위반이 0이어야 한다. 새 라우트를 만들면 `app/e2e/a11y.spec.ts`의 `ROUTES`에 더한다.
- 색 대비 위반은 개별 요소가 아니라 토큰(`app/src/tokens.css`)에서 고치고 `contrast.test.ts`에 그 조합을 더한다.
- 자동 규칙은 WCAG 일부만 잡는다. 키보드·스크린리더 흐름은 아래 화면 확인에서 본다.

## 4. 실제 화면 및 반응형 폭 확인

데스크톱(`1280×800`)과 폰(`390×844`) 두 폭에서 레이아웃 잘림·가로 스크롤·대비 위반이 없는지 확인한다.

- **Orca 내장 브라우저 사용 시**:
  1. 데이터가 있는 화면은 합성 코퍼스로 띄운 `dupesift-server` 주소를 연다(앱 안의 가짜 데이터 모드는 없다):
     `orca tab create --url http://127.0.0.1:<port>/` (또는 `orca goto --url ...`)
  2. `orca snapshot`으로 접근성 트리와 주요 컨트롤 렌더링을 확인하고, `orca click --element <ref>`로 실제 조작 흐름(탭 전환, 그룹 선택, 모달 열기/닫기)을 검증한다.
- **impeccable 점검**:
  `npx impeccable@4.8.0 detect --json app/src`(정적 규칙) 또는 `... detect --json <URL>`(설치된 Chrome·Edge 사용)로 디자인 규칙 위반을 찾는다. 앱 의존성이 아니라 npx가 내려받으므로 버전을 고정한다. 이 명령에는 화면 폭 옵션이 없으므로(4.8.0 기준 `--json`·`--github`·`--list-rules`·`--scope`뿐) 두 폭 확인은 위 브라우저 흐름이나 `npm --prefix app run e2e`로 한다.
