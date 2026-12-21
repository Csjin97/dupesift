# 단일 디코드 파이프라인: 업계·연구 현황과 보완 대안 (2026-11-30)

범위: 웹 조사만 함(저장소 수정·빌드·측정 없음). 각 주장에 출처 링크를 달았다. 1차 출처로 확인하지 못한 내용은 **추정**으로 표시했다.
우리 구조(요약): 파일당 FFmpeg 1회(`-skip_frame noref`) → pHash(원해상도 gray) + 1 fps 256² RGB 학생 CNN(512-d, PCA128) + Chromaprint를 한 번에 추출 → 후보 생성 → 학습 정렬 검증.

## 요약

- **"한 번 디코드해서 여러 기술자로 나누는" 구조가 주류다.** 스트리밍·분석 프레임워크는 디코드를 한 번 하고 여러 소비자가 같은 버퍼를 쓴다(DeepStream nvstreammux→nvinfer 연쇄, Scanner 데이터플로). 연구 벤치마크(VCSL, VSC22, DnS)는 1 fps 프레임을 한 번 뽑고 여러 특징·모델에 재사용한다. 디코드를 따로 두 번 하는 경우는 대부분 **CLI 도구를 이어 붙인 결과**다(vPDQ·TMK가 각각 ffmpeg 호출). 우리의 단일 패스는 업계 방향과 맞는다.
- **연구에서 계층(cascade)을 두는 곳은 추출 단계가 아니라 비교 단계다.** DnS는 모든 영상에 coarse(4 KB)와 fine 특징을 미리 저장하고, selector로 fine 비교만 줄인다(FIVR-5K에서 쌍의 10%만 fine으로 보내고 mAP 0.85 이상). TMK도 level-1 → level-2 순으로 비교한다. 따라서 **lazy 추출(후보 파일만 학습 추출)은 recall 위험 때문에 후순위**로 둔다.
- **오탐(FP)에 가장 크게 영향을 줄 후보는 정렬·정규화 쪽이다.** VCSL 벤치에서 Hough Voting(HV)은 recall이 가장 높고(86.84) 정밀도가 가장 낮다(36.48). Temporal Network(TN)는 F 64.08, 정밀도 66.11로 가장 높다. 우리의 offset 투표는 HV 계열이므로 **TN/DP 정렬과 score normalization(VSC 기준선)을 비교 평가**하는 것이 1순위다.
- **속도 측면의 후보**: ① 같은 장면 표본을 중복 제거해 추론 생략, ② 여러 파일을 묶는 추론 배치, ③ 학생 모델 INT8 정적 양자화(QDQ, per-channel). INT8은 MobileNet 계열의 양자화 손실과 VNNI 유무에 따라 결과가 달라 **FP·recall 재평가가 필수**다.
- **HW 디코드는 조건부**: FFmpeg 문서에 따르면 대부분의 hwaccel은 재생용이고, 프레임을 시스템 메모리로 다시 복사하면 손해다. 이득은 디코드→리사이즈→추론을 GPU에 머물게 할 때만 난다(NVDEC/DALI/torchcodec 계열). CPU 우선인 현재 구조에서는 선택 경로로만 둔다.
- **압축 도메인 특징(MV·매크로블록)은 분석 속도는 크게 올리지만 복제 검출의 재인코딩 강건성은 근거가 약하다.** CoVA는 디코드 작업을 83.6% 줄였다. 다만 고정 카메라 분석에서 얻은 결과이고, MV 기반 복제 검출 근거는 CC_WEB_VIDEO 실험 한 편뿐이다. `-lowres`는 H.264 디코더에서 지원되지 않는다.
- **견고성은 바로 적용 가능하다.** ORT `RunOptions::SetTerminate`로 다른 스레드에서 진행 중인 Run을 실패로 끊을 수 있다. 여기에 파일당 감시 타이머, 바이트 단위 큐 상한, (필요 시) 추론 프로세스 격리를 더한다.

## 1. 업계·연구 현황

| 시스템/논문 | 디코드 전략 | 기술자 | 출처 |
| --- | --- | --- | --- |
| Meta VSC22 기준선 | 1 fps, 짧은 변 320 + 중앙 crop. 한 번 샘플링 | SSCD 512-d, score normalization. 정렬은 TN | [VSC 논문](https://arxiv.org/html/2306.09489) |
| VSC22 1위(WeChat) | 프레임 기반 이미지 모델. 장면이 여러 개인 프레임은 기술자 여러 개 | ViT 자기지도, 편집 여부 분류기, align-refine | [VSC 논문](https://arxiv.org/html/2306.09489), [DrivenData](https://blog.drivendata.org/blog/meta-vsc-winners), [2305.12361](https://arxiv.org/abs/2305.12361) |
| VSC22 3위(LINE) | 같은 프레임에 multi-crop TTA(2/4/5 view). 편집됐다고 예측한 쿼리만 | ISC-dt1, ConvNeXt 편집 예측, TN | [2304.11964](https://ar5iv.labs.arxiv.org/html/2304.11964) |
| VSC 제약 | 쿼리 영상당 평균 10 s 이내, 6 vCPU + V100 | 최대 1 descriptor/s, 512-d | [VSC 논문](https://arxiv.org/html/2306.09489) |
| VCSL (Ant Group) | `fps=1`로 한 번 샘플링, 같은 프레임에 여러 특징 | RMAC/ViT/DINO/ISC + HV/TN/DP/DTW/SPD | [VCSL repo](https://github.com/alipay/VCSL), [논문](https://arxiv.org/abs/2203.02654) |
| DnS | 1 fps 특징을 한 번 추출 | coarse 1024-d(4 KB/영상), fine 512-d 또는 512 bit, selector | [DnS](https://ar5iv.labs.arxiv.org/html/2106.13266) |
| ViSiL / S2VS | 프레임 단위 영역 특징 | 프레임 유사도 행렬 → CNN 정제 → Chamfer | [ViSiL](https://arxiv.org/abs/1908.07410), [S2VS](https://arxiv.org/abs/2304.03378v2) |
| TransVCL | 프레임 특징 시퀀스 | Transformer self/cross-attention → 유사도 행렬 → 정렬 | [TransVCL](https://arxiv.org/abs/2211.13090v2) |
| SSCD | (이미지) | compact descriptor, entropy 정규화. DISC21에서 SimCLR 대비 +48% | [SSCD](https://arxiv.org/abs/2202.10261) |
| Meta vPDQ | ffmpeg/libav로 프레임 열 생성(예: 1 fps) | 프레임별 PDQ 256 bit, 순서 무시 집합 비교, FAISS 선택 | [vpdq](https://github.com/facebook/ThreatExchange/tree/main/vpdq) |
| Meta TMK+PDQF | ffmpeg 출력을 파이프로 받아 한 번 처리 | PDQF 프레임 특징 → 평균(level-1) + cos/sin(level-2) | [tmk](https://github.com/facebook/ThreatExchange/tree/main/tmk) |
| YouTube Content ID | 비공개 | 참조 파일에서 지문 생성. 오디오·비주얼·AV 참조 유형 | [What is a reference](https://support.google.com/youtube/answer/107004) |
| FFmpeg `signature` | 필터 그래프 안에서 디코드한 프레임 사용 | MPEG-7 video signature(일부만 구현), full/fast 매칭 | [커밋](https://ffmpeg.org/pipermail/ffmpeg-cvslog/2017-March/105334.html) |
| videohash | 1 fps 추출 → 144² 콜라주 | wavelet hash ⊕ 주색, 64 bit | [videohash](https://github.com/akamhy/videohash) |
| Video Duplicate Finder | ffmpeg(선택: 네이티브 바인딩) | 프레임 비교/pHash + 오디오 지문 후보 + DINOv2(ORT) | [VDF](https://github.com/0x90d/videoduplicatefinder) |
| Czkawka | ffmpeg 사용 **추정** | "Similar videos(frames)", 오디오 | [czkawka](https://github.com/qarmin/czkawka) |
| NVIDIA DeepStream | 디코드 1회 → nvstreammux 배치 → 1차·2차 nvinfer 연쇄 | 여러 모델이 같은 배치 버퍼 사용 | [DS FAQ](https://docs.nvidia.com/metropolis/deepstream/6.0/dev-guide/text/DS_FAQ.html), [nvstreammux](https://docs.nvidia.com/metropolis/deepstream/6.1/dev-guide/text/DS_plugin_gst-nvstreammux2.html) |
| Scanner (SIGGRAPH'18) | 압축 영상에서 표본 추출에 맞춘 저장소 + 데이터플로 그래프 | 디코드 1회, 여러 연산자. 희소 표본에서 GPU 최대 17× | [Scanner](https://arxiv.org/abs/1805.07339) |
| CoVA (ATC'22) | 압축 도메인 메타데이터(MB 유형·MV·분할)로 거른 뒤 필요한 프레임만 디코드 | 디코드 작업 −83.6%, 처리량 4.8× | [CoVA](https://ar5iv.labs.arxiv.org/html/2207.00588) |
| CoDecide (WACV'27) | 압축 도메인 학생 모델이 새 내용이 있는 프레임·영역만 디코드 | 전 프레임 디코드+검출 대비 15–24× | [2611.06455](https://arxiv.org/abs/2611.06455) |

**해석**
- **공유 디코드**: 프레임워크(DeepStream, Scanner)와 연구 파이프라인(VCSL, VSC, DnS)은 표본 프레임을 한 번 만들고 여러 특징·모델이 소비한다. VSC 3위 팀은 같은 프레임에서 crop별 기술자를 여러 개 낸다.
- **별도 패스**: 주로 독립 CLI 도구를 조합한 결과다. vPDQ와 TMK는 각각 ffmpeg를 따로 호출한다. 연구에서는 특징을 미리 디스크에 덤프해 재사용하는 방식이 흔하다(**추정**: VCSL이 특징 파일을 배포하는 것이 근거).
- **이유**: 디코드가 병목이다. CoVA는 디코드가 cascade 분석보다 "최대 수 자릿수 느리다"고 쓰고, 우리 측정에서도 pHash 전용 스캔의 88–91%가 디코드다.
- **계층 구조의 위치**: 연구의 cascade는 비교 단계에 있다(DnS selector, TMK level-1/2). 추출 단계 cascade는 압축 도메인 분석 시스템(CoVA, CoDecide)에서 주로 쓰인다.

## 2. 우리 방식에 더할 방법 (채택 순서: FP → recall → 속도 → 자원)

| 순위 | 방법 | 주 효과 | 기대 효과 | 위험 | 코드 재사용 라이선스 |
| --- | --- | --- | --- | --- | --- |
| 1 | 정렬 방식 비교: TN/DP vs 현재 offset 투표 | FP↓ | VCSL에서 HV 정밀도 36.48 → TN 66.11(다른 특징·데이터라 우리 효과는 **추정**) | recall 감소 가능(HV recall 86.84 vs TN 낮음) | VCSL MIT |
| 2 | Score normalization(배경 분포 기반) | FP↓ | VSC: 정규화 없는 L2는 빈 프레임 오매칭으로 실패 | 배경 집합 필요, 임계값 재보정 | VSC 기준선 코드(라이선스 **미확인**) |
| 3 | 감시·취소: ORT terminate + 타임아웃 + 큐 바이트 상한 | 안정성 | 멈춘 Run 1건이 패스 전체를 막는 문제 해소 | terminate가 커널 실행 중간에 즉시 반응하는지 **미확인** | ORT MIT |
| 4 | 연속 표본 중복 제거(정적 장면 추론 생략) | 속도 | 추론량 감소(정적 영상에서 큼, **추정**) | 정렬용 시간축 유지 필요 | 자체 구현 |
| 5 | 파일 간 추론 배치 | 속도 | CPU 처리량 증가(**추정**) | 큐 메모리, 지연 | 자체 구현 |
| 6 | INT8 정적 QDQ 양자화(per-channel) | 속도·자원 | VNNI CPU에서 이득. 구형 CPU는 오히려 느릴 수 있음 | MobileNet 계열 정확도 손실 | ORT MIT |
| 7 | 영상 단위 pooled 벡터(level-0) | 매칭 속도 | DnS coarse 4 KB/영상, 0.018 s/쿼리 | 부분 복제 recall↓ → 필터로만 사용 | S2VS MIT, DnS 라이선스 **미확인** |
| 8 | VSC식 강건성(multi-crop·적층 영상 분리) | recall↑ | 크롭·PIP·적층 편집 대응 | 추론량 ×N, FP 가능성 | VSC22-Submission MIT |
| 9 | HW 디코드 + GPU 상주 전처리 | 속도(GPU 사용자) | pHash 전용 모드 디코드 병목 완화(**추정**) | 복사 비용, 스케일러 차이로 지문 바이트 변경 | NVDEC SDK·torchcodec BSD-3 |
| 10 | ANN 색인(FAISS IVF-PQ/HNSW) | 자원·매칭 속도 | 대규모 라이브러리에서 효과 | HNSW는 벡터 삭제 미지원 | FAISS MIT(**추정**: repo 표기 기준) |
| 11 | lazy 학습 추출(후보 파일만) | 속도 | 학습 패스 생략 | pHash에 안 잡히는 쌍의 recall 손실 | — |
| 12 | 압축 도메인 후보(MV/I-frame) | 속도 | 디코드 대폭 절감(분석 분야 근거) | 재인코딩 강건성 근거 부족, libavcodec 수정 필요 | FFmpeg LGPL(수정본도 LGPL) |
| — | `-lowres` 디코드 | — | H.264 미지원 | — | — |

### 2.1 정렬: TN/DP 및 유사도 행렬 방식
- **근거**: VCSL 갱신 테스트(ISC 특징)에서 TN은 F 64.08, 정밀도 66.11로 가장 높다. HV는 recall 86.84로 가장 높지만 정밀도가 36.48로 가장 낮다. SPD는 F 62.34다([VCSL](https://github.com/alipay/VCSL)). VSC 기준선과 VSC 3위도 TN을 쓴다([VSC](https://arxiv.org/html/2306.09489), [LINE](https://ar5iv.labs.arxiv.org/html/2304.11964)).
- **우리에 맞추기**: 이미 계산한 표본 cosine 행렬에 TN(최대 가중 경로)이나 DP를 적용해 현재 offset 투표 + 시간차 거부와 같은 코퍼스에서 비교한다. 학습형인 TransVCL·ViSiL은 2단계로 미룬다(학습 데이터 필요).
- **위험**: 우리 거부 규칙이 이미 HV의 FP를 줄이고 있을 수 있어 실제 차이는 측정해야 안다(**추정**).

### 2.2 Score normalization
- **근거**: VSC 기준선은 DISC21 방식(k=1, β=1.2)을 쓴다. 정규화 없이 L2만 쓰면 빈 프레임의 거짓 매칭 때문에 실패한다([VSC](https://arxiv.org/html/2306.09489)).
- **우리에 맞추기**: 검은 화면·로고·크레딧 표본에서 cosine ≥ 0.70이 나오는 쌍이 FP 원인인지 먼저 확인한다. 정규화는 학생 임베딩에서 배경 집합 k-NN 유사도를 빼는 방식이다.
- **위험**: 배경 집합 선택과 저장이 필요하고, 임계값을 다시 맞춰야 한다.

### 2.3 견고성(멈춤·메모리·HDD)
- **ORT 취소**: `SetTerminate()`는 "이 RunOptions로 실행 중인 모든 Session::Run을 종료"하며, 다른 스레드에서 호출해 강제로 실패시킬 수 있다. 다시 쓰려면 `UnsetTerminate()`가 필요하다([ORT C++ RunOptions](https://onnxruntime.ai/docs/api/c/struct_ort_1_1_run_options.html), [Java](https://onnxruntime.ai/docs/api/java/ai/onnxruntime/OrtSession.RunOptions.html)).
  - 적용: Run마다 RunOptions를 두고, 감시 스레드가 마감 시간을 넘기면 terminate한다. 해당 파일은 실패로 기록하고 패스는 계속한다.
  - 한계: 연산자 하나가 끝나지 않는 경우(드라이버 hang 등)에도 반응하는지는 문서에 없다(**미확인**). 그런 경우에는 추론 워커 프로세스를 분리하고 kill하는 것이 확실한 방법이다(**추정**).
- **DirectML 주의**: DirectML EP는 sustained engineering 상태다. 세션당 동시 Run은 1개이고 mem pattern·병렬 실행 모드를 꺼야 한다([DirectML EP](https://onnxruntime.ai/docs/execution-providers/DirectML-ExecutionProvider.html)).
- **메모리**: 큐 상한을 프레임 개수가 아니라 바이트로 잡는다(4K 원해상도 gray와 256² RGB의 크기 차이). 꽉 차면 디코더 읽기를 멈추는 backpressure로 처리한다(**추정**: 일반 설계 원칙).
- **HDD**: 단일 패스로 읽기량이 이미 10–30% 줄었다(측정값). 같은 물리 디스크의 동시 리더 수를 1–2로 제한하면 seek가 준다(**추정**, 1차 근거 없음 → 측정 필요).

### 2.4 추론량 줄이기: 표본 중복 제거·배치·양자화
- **중복 제거**: 연속 1 fps 표본의 pHash가 거의 같으면(정적 장면) 직전 임베딩을 재사용하고 시간축은 유지한다. 근거는 우리 데이터에서 측정해야 한다(**추정**). VSC 1위는 반대로 장면이 여러 개인 프레임에 기술자를 더 만든다([VSC](https://arxiv.org/html/2306.09489)). 즉 장면 경계 정보는 기술자 수를 늘리거나 줄이는 양쪽 모두에 쓰인다.
- **keyframe 전용 표본은 비권장**: 사본마다 GOP 구조가 달라 같은 시점이 keyframe이 아닐 수 있다(**추정**). VCSL·VSC 모두 균일 1 fps를 쓴다.
- **배치**: DeepStream은 nvstreammux로 여러 소스 프레임을 배치로 묶어 추론한다([nvstreammux](https://docs.nvidia.com/metropolis/deepstream/6.1/dev-guide/text/DS_plugin_gst-nvstreammux2.html)). 우리도 여러 파일의 256² 텐서를 한 배치로 묶을 수 있다. CPU에서 얻는 이득 크기는 **추정**이다.
- **INT8**: ORT는 CNN에 정적 양자화와 S8S8 QDQ를 기본으로 권한다. VNNI가 없는 AVX2/AVX512는 U8S8 경로로 포화 문제가 생길 수 있다. 구형 하드웨어에서는 float보다 느릴 수도 있다([ORT quantization](https://onnxruntime.ai/docs/performance/model-optimizations/quantization.html)). MobileNetV1은 per-tensor 8 bit에서 top-1이 70.50% → 1.80%로 무너졌다([1803.08607](https://arxiv.org/abs/1803.08607)) → **per-channel 필수**, 학생 증류 시 QAT 고려. 채택 전 FP·recall을 재평가한다.

### 2.5 비교 단계 계층(level-0 영상 벡터)
- **근거**: DnS coarse 학생은 1024-d 벡터(4 KB/영상, 0.018 s/쿼리)다. fine attention 학생은 2016 KB/영상, 3.3 s/쿼리다. selector가 FIVR-5K에서 쌍의 10%만 fine으로 보내고 mAP 0.85 이상을 유지한다([DnS](https://ar5iv.labs.arxiv.org/html/2106.13266)). TMK level-1(평균 특징 cosine) → level-2 구조도 같은 발상이다([tmk](https://github.com/facebook/ThreatExchange/tree/main/tmk)).
- **우리에 맞추기**: 표본 임베딩 평균(또는 구간별 평균)을 저장해 전체 복제 쌍을 빠르게 확정하거나 우선순위를 정한다. 부분 복제는 평균이 희석되므로 **배제 필터로 쓰지 않는다**.

### 2.6 HW 디코드와 GPU 상주
- **근거**: NVDEC은 YUV를 비디오 메모리에 쓰고, 후처리를 CUDA에서 할 수 있다([NVDEC 가이드](https://docs.nvidia.com/video-technologies/video-codec-sdk/11.1/nvdec-video-decoder-api-prog-guide)). FFmpeg 문서는 hwaccel이 주로 재생용이며, 프레임을 시스템 메모리로 복사하면 추가 손실이 난다고 적는다([ffmpeg.html](https://ffmpeg.org/ffmpeg.html)). torchcodec은 CUDA 디코드 결과를 텐서로 바로 준다(BSD-3)([torchcodec](https://github.com/pytorch/torchcodec)). CoVA 측정에서 NVDEC 1,431 FPS와 libavcodec 1,230 FPS는 큰 차이가 없다(720p, 32코어, 표 해석은 **추정**)([CoVA](https://ar5iv.labs.arxiv.org/html/2207.00588)).
- **우리에 맞추기**: CPU 기본 경로는 유지한다. GPU가 있으면 디코드→`scale_cuda`/`scale_vaapi`→추론까지 GPU에 머무는 선택 경로를 둔다. 스케일러·색변환 차이로 pHash 바이트가 바뀌므로 `FORMAT_VERSION`과 golden 기준을 분리해야 한다(**추정**).

### 2.7 압축 도메인·저해상도 디코드
- **CoVA**: MB 유형·MV·분할 모드만 꺼내는 partial decode가 16,761 FPS로, 전체 디코드보다 약 12× 빠르다(표 해석 **추정**). libavcodec 수정이 필요하다([CoVA](https://ar5iv.labs.arxiv.org/html/2207.00588)).
- **복제 검출 근거**: MV 이미지 + I-frame cascade 논문(MIPR 2018)은 CC_WEB_VIDEO에서 "높은 recall·정밀도"를 보고했지만 수치를 확인하지 못했다([Yang et al.](https://hit.globalimpact.cn/en/publications/fast-compressed-domain-copy-detection-with-motion-vector-imaging/)). 재인코딩·코덱 변경 시 MV 분포가 바뀌므로 우리 사용 사례(서로 다르게 인코딩된 사본)에서는 recall 위험이 크다(**추정**).
- **`-lowres`**: 옵션 자체는 1/2·1/4·1/8 디코드다([ffmpeg-codecs](https://ffmpeg.org/ffmpeg-codecs.html)). H.264 디코더는 지원하지 않아 0이 아닌 값은 오류였고, 이후 경고 후 디코더 최대값으로 clamp하도록 바뀌었다([2010 패치](https://lists.ffmpeg.org/pipermail/ffmpeg-devel/2010-July/088636.html), [2016 변경](https://lists.mplayerhq.hu/pipermail/ffmpeg-cvslog/2016-August/101566.html)). HEVC·AV1도 미지원으로 **추정** → 효과 없음.
- **이미 쓰는 것**: `skip_frame`(noref/bidir/nokey/nointra), `skip_loop_filter`, `skip_idct`가 FFmpeg의 저비용 디코드 수단이다([ffmpeg-codecs](https://ffmpeg.org/ffmpeg-codecs.html)). loop filter 생략은 VCDB recall −1.3 pp로 이미 기각했다(내부 측정).

### 2.8 ANN 색인
- FAISS 위키: 대규모에서는 coarse quantizer + PQ가 주력이다. HNSW는 그래프 구조상 벡터 삭제를 지원하지 않는다([Faiss indexes](https://www.github.com/facebookresearch/faiss/wiki/Faiss-indexes), [1G vectors](https://github.com/facebookresearch/faiss/wiki/Indexing-1G-vectors/071e77faf16fa611715fd25f3958784c58f11e64)). 사용자 삭제가 잦은 우리 DB에는 IVF 계열이 맞다(**추정**). ANN-Benchmarks에서는 그래프 계열이 대체로 가장 빠르다([1807.05614](https://arxiv.org/pdf/1807.05614)).
- 현재 PCA128 level-1의 후보 생성 시간이 병목인지 먼저 측정한다(Amdahl 5% 규칙).

## 3. 대안 구조 (우리 구조보다 나을 조건)

| 구조 | 나아지는 조건 | 근거 | 비고 |
| --- | --- | --- | --- |
| **GPU 상주 파이프라인**(NVDEC→CUDA 리사이즈→TensorRT/ORT CUDA) | NVIDIA GPU 사용자, 대량 초기 스캔 | DeepStream·DALI·torchcodec 패턴, NVDEC은 SM과 별도 엔진([Dynamo](https://docs.nvidia.com/dynamo/dev/video-understanding/video-decoding)) | CPU 경로와 지문 바이트 분리 필요 |
| **압축 도메인 선별 → 픽셀 디코드** | 정적 장면이 많은 대용량 라이브러리(감시 영상 등) | CoVA −83.6% 디코드, CoDecide 15–24× | 사본 간 재인코딩에 약함(**추정**) |
| **표본 프레임 캐시**(1 fps 축소 프레임 저장) | 모델 교체가 잦을 때(이번 학생 모델 교체처럼) 재디코드를 피함 | Scanner의 표본 중심 저장 설계([Scanner](https://arxiv.org/abs/1805.07339)) | 저장량: 1시간당 3,600장 × 수 KB~수십 KB(**추정**) |
| **비교 단계 selector(DnS)** | 후보 쌍이 매우 많아 학습 정렬 검증이 병목일 때 | DnS 20× 빠르고 저장 240× 적음 | 선택기 학습 데이터 필요 |
| **분리 패스로 복귀** | pHash 전용 사용자가 다수이고 학습 경로를 거의 안 쓸 때(loop filter 유지로 30–55% 느려진 문제) | 내부 측정 | 모드별로 디코드 옵션을 다르게 하는 것이 더 단순(**추정**) |

## 4. 미확인·추정 항목

- VSC22 1·2위의 정확한 프레임 샘플링 fps(논문 초록·블로그에 없음).
- VCSL·DnS·ViSiL 구현이 프레임을 디스크에 덤프해 재사용하는지 여부(특징 파일 배포로 **추정**).
- YouTube Content ID의 디코드·지문 구조(공개 문서는 참조 유형·지문 생성 사실만 설명).
- ORT terminate가 연산자 실행 중간에도 반응하는지 여부.
- CoVA 표 5의 열 대응(헤더가 깨진 상태로 해석).
- HEVC·AV1 디코더의 `lowres` 미지원(H.264만 1차 확인).
- 라이선스 **미확인**: DnS, ViSiL, TransVCL, VSC 기준선 repo, dupeGuru(GPL-3로 알려짐 **추정**). FAISS MIT, hnswlib Apache-2.0은 **추정**(repo에서 다시 확인 필요).
- Video Duplicate Finder는 AGPLv3이고 Krokiet·Cedinia는 GPL-3.0이므로 코드 재사용 금지. Czkawka core/GTK/CLI는 MIT다([czkawka](https://github.com/qarmin/czkawka), [VDF](https://github.com/0x90d/videoduplicatefinder)).
- 기대 효과 수치는 모두 다른 데이터·특징 기준이며, 우리 코퍼스 효과는 측정 전까지 **추정**이다.

## 출처 목록

- Meta VSC 2023 논문: https://arxiv.org/html/2306.09489
- VSC 우승자 블로그: https://blog.drivendata.org/blog/meta-vsc-winners
- VSC22 1위: https://arxiv.org/abs/2305.12361 · 코드(MIT): https://github.com/FeipengMa6/VSC22-Submission
- VSC22 3위(LINE): https://ar5iv.labs.arxiv.org/html/2304.11964
- VCSL: https://arxiv.org/abs/2203.02654 · https://github.com/alipay/VCSL
- DnS: https://ar5iv.labs.arxiv.org/html/2106.13266 · https://github.com/mever-team/distill-and-select
- ViSiL: https://arxiv.org/abs/1908.07410
- S2VS: https://arxiv.org/abs/2304.03378v2 · https://github.com/gkordo/s2vs
- TransVCL: https://arxiv.org/abs/2211.13090v2
- SSCD: https://arxiv.org/abs/2202.10261
- ThreatExchange vPDQ/TMK, BSD: https://github.com/facebook/ThreatExchange/tree/main/vpdq · https://github.com/facebook/ThreatExchange/tree/main/tmk · https://github.com/facebook/ThreatExchange/blob/main/LICENSE
- YouTube Content ID 참조: https://support.google.com/youtube/answer/107004
- FFmpeg signature 필터: https://ffmpeg.org/pipermail/ffmpeg-cvslog/2017-March/105334.html
- FFmpeg 코덱 옵션: https://ffmpeg.org/ffmpeg-codecs.html · hwaccel: https://ffmpeg.org/ffmpeg.html
- FFmpeg H.264 lowres: https://lists.ffmpeg.org/pipermail/ffmpeg-devel/2010-July/088636.html · https://lists.mplayerhq.hu/pipermail/ffmpeg-cvslog/2016-August/101566.html
- videohash: https://github.com/akamhy/videohash
- Video Duplicate Finder: https://github.com/0x90d/videoduplicatefinder
- Czkawka: https://github.com/qarmin/czkawka
- DeepStream: https://docs.nvidia.com/metropolis/deepstream/6.0/dev-guide/text/DS_FAQ.html · https://docs.nvidia.com/metropolis/deepstream/6.1/dev-guide/text/DS_plugin_gst-nvstreammux2.html
- NVDEC: https://docs.nvidia.com/video-technologies/video-codec-sdk/11.1/nvdec-video-decoder-api-prog-guide · Dynamo: https://docs.nvidia.com/dynamo/dev/video-understanding/video-decoding
- torchcodec: https://github.com/pytorch/torchcodec
- Scanner: https://arxiv.org/abs/1805.07339
- CoVA: https://ar5iv.labs.arxiv.org/html/2207.00588 · https://www.usenix.org/conference/atc22/presentation/hwang
- CoDecide: https://arxiv.org/abs/2611.06455
- MV Imaging 복제 검출: https://hit.globalimpact.cn/en/publications/fast-compressed-domain-copy-detection-with-motion-vector-imaging/
- ORT RunOptions: https://onnxruntime.ai/docs/api/c/struct_ort_1_1_run_options.html · https://onnxruntime.ai/docs/api/java/ai/onnxruntime/OrtSession.RunOptions.html
- ORT 양자화: https://onnxruntime.ai/docs/performance/model-optimizations/quantization.html
- ORT DirectML EP: https://onnxruntime.ai/docs/execution-providers/DirectML-ExecutionProvider.html
- MobileNet 양자화: https://arxiv.org/abs/1803.08607
- FAISS: https://www.github.com/facebookresearch/faiss/wiki/Faiss-indexes · https://github.com/facebookresearch/faiss/wiki/Indexing-1G-vectors/071e77faf16fa611715fd25f3958784c58f11e64
- ANN-Benchmarks: https://arxiv.org/pdf/1807.05614
