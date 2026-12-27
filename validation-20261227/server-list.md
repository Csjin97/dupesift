# 개발 PC 서버 측정용 목록

고정 분할 iv-20261227-v2의 split-v2.json을 펼친 UTF-8 TSV다. 분할 SHA-256은 d8a59194c36e2586469c243d5b6c8a016e800f5b0552253e3804bf6b45f7b45d다. 영상은 저장소에 포함하지 않는다.

1. [server-sources.tsv](server-sources.tsv)의 download_url에서 49개 파일을 받아 filename으로 저장하고 bytes와 sha1을 대조한다. URL의 쿼리를 포함해 사용한다. 실패하면 commons_page에서 같은 해시의 버전을 찾는다. 이용 조건과 저작자 표기는 해당 원본 페이지를 참조한다.
2. [server-pairs.tsv](server-pairs.tsv)의 source_a, source_b를 source_id로 연결한다. 모든 구간은 초 단위로 시작을 포함하고 끝을 제외한다. A는 원본 a_start부터 a_end까지다. B는 원본 b_start부터 b_end까지를 잘라 edit_b를 적용한다. output_b_seconds는 편집 후 길이다. positive가 0인 500쌍은 양쪽 모두 6초이며 추가 편집이 없다. 연단 300쌍은 같은 회의의 30개 클립을 재사용한다. 원본 전체를 동일 파일로 비교하지 않는다.
3. [server-gt.tsv](server-gt.tsv)는 양성 300쌍의 정답 400구간이다. original은 A 원본 시간, clip_a와 clip_b는 잘라낸 A와 편집한 B의 상대 시간이다. pair_id로 연결한다. 삽입은 두 줄이며 삽입된 검은 구간은 제외한다.

편집 좌표는 score.py의 256×256 RGB 기준이다. mask_left(w)는 왼쪽 w열을 검게 한다. band(h)는 [240-h,240)행을 검게 한다. insert_black(6,2)는 6초에 검은 화면 2초를 삽입한다. partial은 B의 배경 원본이 A와 다르다. replace_from_A(d,l,2)는 A 클립 d초부터 l초 분량을 가져와 각 변에서 crop_each_edge의 픽셀만큼 자르고 256×256으로 bilinear 확대 후 mask_rows의 행을 검게 만든 다음 B의 2초부터 같은 길이만큼 덮어쓴다. 이때 B 길이는 12초로 유지한다.

원래 진단은 1fps 영상 프레임만 비교했다. 서버 측정에서는 오디오 처리, 인코딩과 main 커밋을 기록하고 제품과 후보에 같은 입력을 사용한다. 검증 전용이며 학습과 임계값 선택에서 제외한다.
