// 셸 명령에서 실행되지 않는 글자(heredoc 본문, 따옴표 문자열)를 지운다. 훅이 커밋 메시지나 스크립트
// 본문의 단어를 명령으로 오인하지 않게 한다.

// heredoc 본문(`<<'EOF' ... EOF`)과 PowerShell here-string(`@' ... '@`, `@" ... "@`).
export function stripHeredocs(command) {
  return command
    .replace(/<<-?\s*(['"]?)(\w+)\1[^\n]*\n[\s\S]*?\n\s*\2\s*(?:\n|$)/g, "\n")
    .replace(/@(['"])\n[\s\S]*?\n\1@/g, "''");
}

// heredoc에 더해 한 줄 따옴표 문자열까지 지운다. 따옴표 안에 실제 명령을 넣어 실행하는 형태
// (`powershell -Command "cargo test"`)를 봐야 하는 훅은 stripHeredocs만 쓴다.
export function stripLiterals(command) {
  return stripHeredocs(command)
    .replace(/'[^'\n]*'/g, "''")
    .replace(/"(?:[^"\\\n]|\\.)*"/g, '""');
}
