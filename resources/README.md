# 리소스

| 경로 | 용도 |
| --- | --- |
| `icons/ui/` | GPUI 화면에 사용하는 단색 SVG |
| `icons/app/icon.png` | 제공된 앱 아이콘 원본 |
| `icons/app/icon.ico` | Windows 앱, 트레이, 설치 프로그램용 아이콘 |
| `fonts/pretendard/` | 데스크톱 빌드에서 변환해 내장하는 가변 폰트와 OFL 라이선스 |
| `images/` | README 등 문서용 이미지 |

`desktop/src/layout.rs`에서 SVG를 포함합니다. 단색 도형은 `currentColor`를 사용하며
`fill="none"`과 선 두께, viewBox는 유지합니다. `check-16.svg`와 `check-24.svg`는
크기와 선 두께가 다른 디자인입니다.

저장소 루트에서 `cargo xtask icon`을 실행하면 원본 PNG에서 16~256px 크기 13종을
생성해 ICO에 저장합니다. 원본도 교체하려면 `cargo xtask icon "새 원본.png"`를 실행합니다.
한 변이 256px 이상인 정사각형 PNG를 사용하세요.
