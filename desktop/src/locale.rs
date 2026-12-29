use super::*;

pub(super) fn preferences_file(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default())
        .join("com.ltac.desktop")
        .join(name)
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Language {
    Korean,
    English,
    Japanese,
}

pub(super) fn language() -> Language {
    let code =
        fs::read_to_string(preferences_file("ui-language.txt")).unwrap_or_else(|_| system_locale());
    match code.split(['-', '_']).next() {
        Some("ko") => Language::Korean,
        Some("ja") => Language::Japanese,
        _ => Language::English,
    }
}

impl Language {
    pub(super) fn label(self, key: &'static str) -> &'static str {
        let tr = self.translator();
        match key {
            "키를 눌러주세요" => tr(key, "Press a key", "キーを押してください"),
            "다른 키 사용" => tr(key, "Use another key", "別のキーを使用"),
            "저장 중" => tr(key, "Saving", "保存中"),
            "분" => tr(key, "m", "分"),
            "초" => tr(key, "s", "秒"),
            "시스템" => tr(key, "System", "システム"),
            "다크" => tr(key, "Dark", "ダーク"),
            "라이트" => tr(key, "Light", "ライト"),
            "단축키 지정" => tr(key, "Set shortcut", "ショートカットを設定"),
            "단축키 설정" => tr(key, "Shortcut", "ショートカット設定"),
            "기기 목록" => tr(key, "Devices", "デバイス一覧"),
            "연결된 기기가 없습니다" => tr(
                key,
                "No devices connected",
                "接続されたデバイスはありません",
            ),
            "HDMI 선택" => tr(key, "Select HDMI", "HDMIを選択"),
            "화면 보호 시작 시간" => {
                tr(key, "Screen protection delay", "画面保護の開始時間")
            }
            "화면 보호 단축키" => {
                tr(key, "Screen protection shortcut", "画面保護ショートカット")
            }
            "PC 단축키로 TV 화면을 끄고 켭니다" => tr(
                key,
                "Turn the TV screen off and on with a PC shortcut",
                "PCのショートカットでTV画面を消灯・点灯します",
            ),
            "전원" => tr(key, "Power", "電源"),
            "전원 동기화" => tr(key, "Power sync", "電源の同期"),
            "PC 전원에 맞춰 TV도 자동으로 켜지고 꺼집니다" => tr(
                key,
                "Automatically turn your TV on and off with your PC",
                "PCの電源に合わせてTVを自動でオン・オフにします",
            ),
            "TV 단독 사용 시 전원 유지" => tr(
                key,
                "Keep TV on during other use",
                "TV単独使用時は電源を維持",
            ),
            "PC가 아닌 TV 화면을 사용 중일 때는 TV를 끄지 않습니다" => tr(
                key,
                "Keep your TV on while using apps or another input",
                "アプリや他の入力を使用中はTVをオフにしません",
            ),
            "절전 단축키" => tr(key, "Sleep shortcut", "スリープショートカット"),
            "PC와 TV를 함께 절전 상태로 전환합니다" => tr(
                key,
                "Put your PC and TV to sleep together",
                "PCとTVを同時にスリープにします",
            ),
            "화면 보호" => tr(key, "Screen protection", "画面保護"),
            "게임" => tr(key, "Gaming", "ゲーム"),
            "게임 집중 모드" => tr(key, "Gaming focus mode", "ゲーム集中モード"),
            "플레이 중 바탕화면을 어둡게 유지합니다" => tr(
                key,
                "Keeps the desktop dark while you play",
                "プレイ中はデスクトップを暗く保ちます",
            ),
            "등록된 게임" => tr(key, "Registered games", "登録済みゲーム"),
            "등록된 게임 없음" => tr(key, "None registered", "登録なし"),
            "게임 관리" => tr(key, "Manage games", "ゲーム管理"),
            "실행 중인 앱" => tr(key, "Running apps", "実行中のアプリ"),
            "등록" => tr(key, "Add", "登録"),
            "등록 해제" => tr(key, "Remove", "登録解除"),
            "등록 중" => tr(key, "Adding…", "登録中…"),
            "해제 중" => tr(key, "Removing…", "解除中…"),
            "아직 등록된 게임이 없어요." => tr(
                key,
                "No games registered yet.",
                "登録したゲームはありません。",
            ),
            "게임을 등록할 수 없어요." => tr(
                key,
                "Could not add the game.",
                "ゲームを登録できませんでした。",
            ),
            "실행 중인 앱을 확인하고 있어요." => tr(
                key,
                "Checking for running apps…",
                "実行中のアプリを確認しています…",
            ),
            "앱 목록을 읽지 못했어요. 다시 확인하고 있습니다." => tr(
                key,
                "Could not load running apps. Retrying…",
                "アプリを取得できませんでした。再試行中です…",
            ),
            "추가할 게임이 보이지 않으면 게임 창을 먼저 여세요." => tr(
                key,
                "Open the game window to add it here.",
                "追加するゲームのウィンドウを開いてください。",
            ),
            "Windows 배경을 변경하지 못했어요. 다시 시도하고 있습니다." => tr(
                key,
                "Could not change the Windows background. Retrying…",
                "Windowsの背景を変更できませんでした。再試行中です。",
            ),
            "자동 화면 보호" => tr(key, "Automatic screen protection", "自動画面保護"),
            "PC 미사용 시 화면을 끕니다" => tr(
                key,
                "Turns the screen off when your PC is idle",
                "PCを使用していないときに画面を消します",
            ),
            "일반" => tr(key, "General", "一般"),
            "언어" => tr(key, "Language", "言語"),
            "테마" => tr(key, "Theme", "テーマ"),
            "작업 표시줄" => tr(key, "Taskbar", "タスクバー"),
            "투명 작업 표시줄" => tr(key, "Transparent taskbar", "透明なタスクバー"),
            "평소엔 투명하고, 창을 최대화하면 검게 바뀝니다." => tr(
                key,
                "Usually transparent, turns black when a window is maximized.",
                "普段は透明で、ウィンドウを最大化すると黒になります。",
            ),
            "작업 표시줄 스타일을 적용하지 못했어요." => tr(
                key,
                "Could not apply the taskbar style.",
                "タスクバーの外観を変更できませんでした。",
            ),
            "탐색기가 다시 시작돼 작업 표시줄 효과를 중단했어요. 설정은 유지됩니다." => {
                tr(
                    key,
                    "Explorer restarted. The taskbar effect stopped. Your setting is saved.",
                    "エクスプローラーが再起動したため、効果を停止しました。設定は保持されます。",
                )
            }
            "확인 중" => tr(key, "Checking", "確認中"),
            "업데이트 확인" => tr(key, "Check for updates", "更新を確認"),
            "업데이트 진행 중" => tr(key, "Installing update", "更新中"),
            "업데이트 완료" => tr(key, "Update complete", "更新完了"),
            "최신 버전" => tr(key, "Up to date", "最新バージョン"),
            "다시 확인" => tr(key, "Check again", "再確認"),
            "연결할 장치를 선택하세요" => {
                tr(key, "Select a device to connect", "接続するデバイスを選択")
            }
            "장치를 찾을 수 없어요" => {
                tr(key, "No devices found", "デバイスが見つかりません")
            }
            "같은 네트워크에 연결되어 있는지 확인해주세요" => tr(
                key,
                "Make sure both devices are on the same network",
                "同じネットワークに接続されているか確認してください",
            ),
            "직접 입력" => tr(key, "Enter manually", "手動入力"),
            "연결" => tr(key, "Connect", "接続"),
            "정보 수정" => tr(key, "Edit details", "情報を編集"),
            "IP 주소" => tr(key, "IP address", "IPアドレス"),
            "MAC 주소" => tr(key, "MAC address", "MACアドレス"),
            "MAC 주소 (선택)" => tr(key, "MAC address (optional)", "MACアドレス（任意）"),
            "저장" => tr(key, "Save", "保存"),
            "연결하지 못했어요" => tr(key, "Could not connect", "接続できませんでした"),
            "연결 완료" => tr(key, "Connected", "接続完了"),
            "TV에서 연결을 허용해 주세요" => tr(
                key,
                "Allow the connection on your TV",
                "TVで接続を許可してください",
            ),
            "TV 전원과 네트워크를 확인해주세요" => tr(
                key,
                "Check your TV power and network",
                "TVの電源とネットワークを確認してください",
            ),
            "다시 시도" => tr(key, "Try again", "再試行"),
            "삭제" => tr(key, "Delete", "削除"),
            _ => key,
        }
    }
    pub(super) fn code(self) -> &'static str {
        self.translator()("ko", "en", "ja")
    }
    pub(super) fn translator<'a>(self) -> impl Fn(&'a str, &'a str, &'a str) -> &'a str + Copy {
        move |ko, en, ja| match self {
            Self::Korean => ko,
            Self::English => en,
            Self::Japanese => ja,
        }
    }
    pub(super) fn error(self, key: &str) -> &str {
        let tr = self.translator();
        match key {
            "화면 보호 권한이 없습니다. TV를 다시 연결해 권한을 승인해주세요." => {
                tr(
                    key,
                    "Screen protection permission is missing. Reconnect your TV and approve access.",
                    "画面保護の権限がありません。TVを再接続してアクセスを許可してください。",
                )
            }
            "화면 보호 요청을 완료하지 못했어요. TV와 연결 상태를 확인해주세요." => {
                tr(
                    key,
                    "Screen protection failed. Check your TV and connection.",
                    "画面保護の要求を完了できませんでした。TVと接続状態を確認してください。",
                )
            }
            "이미 다른 LTAC 단축키에 지정된 조합입니다." => tr(
                key,
                "This combination is already assigned to another LTAC shortcut.",
                "この組み合わせは別のLTACショートカットに割り当てられています。",
            ),
            "화면 보호 시간은 10초에서 30분 사이로 지정해주세요." => tr(
                key,
                "Choose a screen protection delay between 10 seconds and 30 minutes.",
                "画面保護の開始時間は10秒から30分の間で指定してください。",
            ),
            "설정을 저장하지 못했어요." => tr(
                key,
                "Could not save settings.",
                "設定を保存できませんでした。",
            ),
            "다른 작업을 처리 중입니다." => tr(
                key,
                "Another operation is in progress.",
                "別の処理を実行中です。",
            ),
            "TV는 최대 16대까지 연결할 수 있어요." => tr(
                key,
                "You can connect up to 16 TVs.",
                "接続できるTVは最大16台です。",
            ),
            "기기를 찾을 수 없어요." => {
                tr(key, "Device not found.", "デバイスが見つかりません。")
            }
            "IP 주소를 확인해주세요." => tr(
                key,
                "Check the IP address.",
                "IPアドレスを確認してください。",
            ),
            "이미 연결된 TV의 IP 주소입니다." => tr(
                key,
                "This TV IP address is already connected.",
                "このTVのIPアドレスはすでに接続されています。",
            ),
            "다른 앱에서 사용 중인 단축키입니다." => tr(
                key,
                "This shortcut is used by another app.",
                "このショートカットは別のアプリで使用されています。",
            ),
            "단축키를 등록하지 못했어요." => tr(
                key,
                "Could not register the shortcut.",
                "ショートカットを登録できませんでした。",
            ),
            "단축키 등록 시간이 초과되었어요." => tr(
                key,
                "Shortcut registration timed out.",
                "ショートカットの登録がタイムアウトしました。",
            ),
            "지원하는 키 조합을 입력해주세요." => tr(
                key,
                "Enter a supported key combination.",
                "対応するキーの組み合わせを入力してください。",
            ),
            "단축키를 지정해주세요." => {
                tr(key, "Set a shortcut.", "ショートカットを設定してください。")
            }
            "TV 절전 요청 시간이 초과되었어요." => tr(
                key,
                "TV sleep request timed out.",
                "TVのスリープ要求がタイムアウトしました。",
            ),
            "PC를 절전 상태로 전환하지 못했어요." => tr(
                key,
                "Could not put the PC to sleep.",
                "PCをスリープにできませんでした。",
            ),
            "이 PC에서 절전을 사용할 수 없어요." => tr(
                key,
                "Sleep is unavailable on this PC.",
                "このPCではスリープを使用できません。",
            ),
            "절전 권한을 확인하지 못했어요." => tr(
                key,
                "Could not check sleep permissions.",
                "スリープ権限を確認できませんでした。",
            ),
            "절전 권한을 찾지 못했어요." => tr(
                key,
                "Sleep permissions were not found.",
                "スリープ権限が見つかりませんでした。",
            ),
            "절전 권한을 활성화하지 못했어요." => tr(
                key,
                "Could not enable sleep permissions.",
                "スリープ権限を有効にできませんでした。",
            ),
            "현재 계정에 절전 권한이 없어요." => tr(
                key,
                "This account does not have sleep permissions.",
                "このアカウントにはスリープ権限がありません。",
            ),
            "상태를 읽을 수 없습니다." => {
                tr(key, "Could not read status.", "状態を読み取れません。")
            }
            "요청을 완료하지 못했어요. TV 전원과 네트워크를 확인하고 다시 시도해 주세요." => {
                tr(
                    key,
                    "Could not complete the request. Check your TV power and network, then try again.",
                    "要求を完了できませんでした。TVの電源とネットワークを確認し、再試行してください。",
                )
            }
            "TV를 자동으로 켤 수 없어요. TV의 네트워크 켜기 설정을 확인해 주세요." => {
                tr(
                    key,
                    "Could not wake the TV automatically. Check the network wake setting on your TV.",
                    "TVを自動でオンにできません。TVのネットワーク起動設定を確認してください。",
                )
            }
            "TV를 끄지 못했어요. 연결 상태를 확인해 주세요." => tr(
                key,
                "Could not turn off the TV. Check the connection.",
                "TVをオフにできません。接続状態を確認してください。",
            ),
            "연결된 기기가 없어요." => tr(
                key,
                "No devices connected.",
                "接続されたデバイスはありません。",
            ),
            "기기 정보에서 MAC 주소를 확인해주세요." => tr(
                key,
                "Check the MAC address in device details.",
                "デバイス情報でMACアドレスを確認してください。",
            ),
            "기기 동기화가 종료되었어요." => tr(
                key,
                "Device sync has stopped.",
                "デバイスの同期が終了しました。",
            ),
            "자동 동기화를 시작하지 못했어요. TV 연결을 확인해 주세요." => {
                tr(
                    key,
                    "Could not start automatic sync. Check your TV connection.",
                    "自動同期を開始できません。TVの接続を確認してください。",
                )
            }
            "TV에 연결할 수 없어요. TV 전원과 네트워크를 확인하고 다시 시도해 주세요." => {
                tr(
                    key,
                    "Could not connect to the TV. Check its power and network, then try again.",
                    "TVに接続できません。TVの電源とネットワークを確認し、再試行してください。",
                )
            }
            "다시 검색한 뒤 TV를 선택해 주세요." => tr(
                key,
                "Search again and select a TV.",
                "再検索してTVを選択してください。",
            ),
            "검색된 TV를 선택해 주세요." => tr(
                key,
                "Select a discovered TV.",
                "検出されたTVを選択してください。",
            ),
            "설정 경로를 확인해주세요." => tr(
                key,
                "Check the settings path.",
                "設定のパスを確認してください。",
            ),
            "이미 연결된 TV입니다. 기기 목록에서 확인해주세요." => tr(
                key,
                "This TV is already connected. Check the device list.",
                "このTVはすでに接続されています。デバイス一覧を確認してください。",
            ),
            "전원 서비스가 요청을 완료하지 못했어요. TV와 네트워크를 확인해 주세요." => {
                tr(
                    key,
                    "The power service could not complete the request. Check your TV and network.",
                    "電源サービスが要求を完了できません。TVとネットワークを確認してください。",
                )
            }
            "전원 서비스에 요청하지 못했어요. 서비스 실행 상태를 확인해 주세요." => {
                tr(
                    key,
                    "Could not contact the power service. Check that the service is running.",
                    "電源サービスに要求できません。サービスの実行状態を確認してください。",
                )
            }
            "전원 서비스 연결이 끊어졌어요. 다시 연결하고 있습니다." => tr(
                key,
                "Power service disconnected. Reconnecting.",
                "電源サービスとの接続が切れました。再接続中です。",
            ),
            _ => key,
        }
    }
}
