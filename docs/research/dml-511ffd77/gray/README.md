# 선명도 계산과 오디오 사전 확인

공개 511ffd77 기반 실험. 제품 기본값 변경 보류. 첫 idle 평균은 A 9.389초, B 9.307초, C 9.308초다. 두 변경을 합쳐 약 0.9% 단축됐지만 같은 조건에서도 약 1초씩 변동해 전체 속도 개선은 확인되지 않았다. B와 C 차이는 0.001초다.

- A는 synth-511ffd77, B와 C는 gray-511-1 (9c81ef01)이다. B만 DUPESIFT_TRIAL_KEEP_AUDIO_RETRY=1로 기존 시도를 유지했다. B에도 트랙 정보 전달 비용은 포함된다.
- [워커 예산](../budget/README.md)과 동일한 두 합성 세트, 각 30편. DirectML FP32, full, worker 8, HDD 슬롯 4, 디코드 2스레드, 정밀 세션 요청 3. 실행 순서는 1a1 1b1 1c1 2c1 2b1 2a1 2a2 2b2 2c2 1c2 1b2 1a2. 각 실행에서 GPU 점검 통과. 캐시를 강제로 비우지 않았다.
- 두 세트 모두 TP 15/15. FP는 각각 84/420, 11/420이며 제품 대비 신규 FP와 잃은 TP는 0쌍이다. 세트별 첫 A와 파일 경로로 대조한 두 지문, 부분 지문, 선명도·DCT, 표본 수, pHash, 양자화 스케일이 전부 같다. 학습 임베딩만 1b1의 한 파일에서 1바이트 달랐다. 같은 파일의 이전 기준 실행 roles-1a2도 1b1과 완전히 같고 roles-1a1과 roles-1a3은 1a1과 같다. 실제 라이브러리 정확도는 미측정이다.
- 4f762dc2는 정수 누적과 경계 처리를 유지하면서 16픽셀씩 읽는다. 릴리스 단독 30장 기준 장당 1080p 1.203→0.290ms, 4K 5.025→1.183ms. 파일별 quality_ms 합 평균은 1705→414ms. 동시 실행 합은 경과 시간이 아니다. 저장 형식과 계산식은 같다.
- C에서 무음 MP4의 오디오 트랙 부재 재시도는 120→0회였다. 소리가 없는 오디오 트랙도 트랙이 있으면 종전대로 처리한다. ONNX 누적 시간은 B 4120→C 5157ms로 늘었다. 원인은 확인되지 않았다. CPU 사용량이나 전력 절감은 측정하지 않았다.
- 이후 형식 확대는 위 속도 실험에 포함되지 않는다. 별도 프로세스 없이 기존 파서의 단일 영상 트랙을 확인한다. MP4·M4V·MOV·3GP는 정상 헤더만, MKV·WebM은 트랙 테이블을 사용한다. 기존 FFprobe 경로는 AVI·ASF·MXF의 정상 출력에서 선언 개수와 실제 목록이 모두 1인 영상만 처리한다. 불확실하거나 스트림이 추가될 수 있는 경우 기존 시도와 복구를 유지한다.
- MP4·M4V·MOV·3GP·MKV·AVI 각 오디오 유무를 포함한 12가지 FFmpeg 사례에서 힌트와 지문을 비교했다. WebM·ASF·MXF는 실제 파일로 확인하지 않았다. 번들은 로컬 FFmpeg이며 고정 배포본 인증에 해당하지 않는다.

## 실행별 기록

순서대로 RunId, idle 초, 오디오 부재 재시도 수, quality·gray callback·split wall·ONNX 합(ms), job peak commit MiB, match pass total_ms 합, FP, TP, 판정 쌍 일치, 위 9개 필드별 차이 파일 수, 임베딩 차이 바이트 수다. 마지막 세 줄은 조건별 평균이다.

```text
gray-1a1 9.623 30 1701.658 3049.808 22823.282 3744.129 1710.445 71 84 15 True 000000000 0
gray-1a2 8.597 30 1700.915 3147.083 24232.974 4243.873 1752.008 39 84 15 True 000000000 0
gray-1b1 8.52 30 409.306 1663.952 22841.412 3964.706 1748.34 20 84 15 True 000000001 1
gray-1b2 8.52 30 422.062 1687.62 23215.801 4629.77 1743.805 66 84 15 True 000000000 0
gray-1c1 9.598 0 415.86 1726.023 26148.257 5997.957 1744.219 22 84 15 True 000000000 0
gray-1c2 8.502 0 419.865 1672.258 23894.606 4968.112 1745.52 21 84 15 True 000000000 0
gray-2a1 9.593 30 1719.562 3099.015 27761.283 4145.262 1772.289 25 11 15 True 000000000 0
gray-2a2 9.743 30 1697.903 3054.165 27366.463 3935.744 1774.992 24 11 15 True 000000000 0
gray-2b1 9.546 30 409.379 1641.327 27727.252 4045.043 1771.125 29 11 15 True 000000000 0
gray-2b2 10.643 30 414.32 1667.357 27910.382 3839.317 1755.703 82 11 15 True 000000000 0
gray-2c1 9.561 0 404.295 1649.776 27178.72 4836.152 1764.227 26 11 15 True 000000000 0
gray-2c2 9.571 0 410.462 1687.908 27294.586 4827.269 1771.926 26 11 15 True 000000000 0
a 9.389 30 1705.01 3087.518 25546.0 4017.252 1752.434 39.75
b 9.307 30 413.767 1665.064 25423.712 4119.709 1754.743 49.25
c 9.308 0 412.621 1683.991 26129.042 5157.372 1756.473 23.75
```

## 지문 검사

t2-fingerprint 전후 각각 137 통과, 실패 0, 무시 1.

```text
test tier1::tests::golden_dct2d_lowblock_to_bits ... ok
test tier1::tests::golden_dct_energy_to_bits ... ok
test tier1::tests::golden_downscale_to_bits ... ok
test tier1::tests::golden_laplacian_variance_to_bits ... ok
test tier1::tests::laplacian_accumulator_boundaries_match_scalar_extremes ... ok
test tier1::tests::laplacian_variance_simd_matches_scalar_bit_identical ... ok
test tier1::tests::simd_dct_is_bit_identical_to_scalar_reference ... ok
test golden_empty_tier1_bytes ... ok
test golden_empty_tier2_bytes ... ok
test golden_motion_v8_bounded_and_truncation_rejected ... ok
test golden_nonempty_tier1_and_tier2_bytes ... ok
```
