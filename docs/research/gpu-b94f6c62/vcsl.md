# VCSL 재측정과 표본 차이

**판정 보류.** 확보한 영상이 1편이어서 채점할 쌍이 없었다. GPU 요청 2회 모두 입력 처리가 끝난 뒤 GPU 점검을 통과했다. GPU 처리량이나 정확도를 검증하는 데 이 수치를 사용할 수 없다.

## 자료

- VCSL 정답 저장소 29ce63909ce605a73335ce48d1e21f395b4b503c. 기존 yt-dlp 2026.08.19, 480p 상한, 5 MiB/s, 쿠키 없음. 공개 b94f6c62의 download_vcsl.py를 사용했다. 보호되는 음악을 외부에서 받지 않도록 music videos 세트 166195ba의 5편을 요청에서 제외했다.
- Bilibili와 YouTube 모두 HTTP 403 이후 그 도메인의 요청을 중단했다. 성공한 파일은 f8539c582b69477fb0141efaa395abf2 한 편(640×360, 100초, 7,048,420바이트, SHA-256 c43dd0983a30427948734881b03d205f074562e4a0c9f9bd8e30062c68b8403a).
- 개발 PC의 UUID는 b94f6c62의 eval-sources.tsv에 있는 VCSL 원본 ID를 videos_url_uuid.csv와 대조해 복원했다. 정렬한 UUID를 쉼표로 연결한 SHA-256 앞 16자는 개발 PC 46편 1deff185781bdc7f, 학습 PC 1편 dd274c8448bb2019. [누락 45개](vcsl-missing.txt), 추가 0개.
- 개발 PC 참고값은 5600G CPU 58.2초·20.7ms/장·FP 0/315·TP 151/152다. 표본이 달라 상대 성능을 산출하지 않았다. 같은 표본을 검증하려면 접근 권한이 있는 기존 평가 라이브러리를 연결해야 한다.

## 실행 조건

이전 빌드가 정리되어 공개 b94f6c6232a78405e6c16048e792a7f0fc9d74ca에서 같은 gpu-b94f6c62 ID로 all을 재빌드했다. 이번 서버 SHA-256은 1c8e1907f788142f000b4523908f4a1f151403d1ef8040320fc3d8a277781b1a. doctor 전 항목 통과. Windows, 7800X3D, RTX 5070 Ti 616.56. 새 DB, Precise, 3세션, WorkerLimit 6, full. GPU 행만 GpuInference 활성화. 이번 서버 실험은 제품 FP32 모델만 사용했다.

| RunId | 첫 idle 초 | FP / 음성 | TP / 양성 | GPU 점검 ms | ONNX 합 ms | 장수 | ms/장 | wall 합 ms | FFmpeg 읽기 대기 합 ms | 대기/wall | private 최대 MiB | GPU 평균/최대 % (표본 수) |
|---|---:|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| vcsl-cpu-1 | 2.0591 | 0/0 | 0/0 | 꺼짐 | 924.21 | 100 | 9.242 | 990.95 | 659.42 | 66.5% | 167.3 | 0.6/1 (5) |
| vcsl-gpu-1 | 2.0821 | 0/0 | 0/0 | 1311 | 962.13 | 100 | 9.621 | 1029.89 | 773.90 | 75.1% | 166.9 | 2/3 (5) |
| vcsl-cpu-2 | 2.0621 | 0/0 | 0/0 | 꺼짐 | 891.23 | 100 | 8.912 | 957.42 | 667.17 | 69.7% | 167.2 | 0/0 (4) |
| vcsl-gpu-2 | 2.0720 | 0/0 | 0/0 | 1209 | 951.93 | 100 | 9.519 | 1020.04 | 724.13 | 71.0% | 167.0 | 1.2/3 (5) |

0/0은 분모가 없어 평가 불가다. 첫 idle 평균 CPU 2.0606초, GPU 요청 2.0771초(0.992배). 두 GPU 실행의 프로필 종료 후 각각 113ms, 23ms 지나 점검 통과가 기록됐다. 전 실행 batch_hist는 크기 2로 50회, daemon_progress의 gpu_inference_fallback_reason은 관측 시 모두 null. nvidia-smi로 extracting 중 약 200ms 간격 장치 전체를 표본화했다. wall과 추론 및 읽기 대기는 겹쳐 합산할 수 없다.

각 실행에서 동일하게 기록된 두 줄은 다음과 같다.

```text
decode fallbacks since the last match pass files_decoded=1 surface_retry=0 hardware_to_software=0 hardware_to_software_partway=0 timestamp_grid=0 split_to_standard=0 native_to_ffmpeg=0
decode fallbacks since the last match pass files_decoded=0 surface_retry=0 hardware_to_software=0 hardware_to_software_partway=0 timestamp_grid=0 split_to_standard=0 native_to_ffmpeg=0
```
