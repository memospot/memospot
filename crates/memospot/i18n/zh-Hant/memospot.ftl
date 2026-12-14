appmenu = &應用程式
appmenu-browse-data-directory = &瀏覽數據目錄…
appmenu-browse-downloads-directory = &瀏覽下載目錄…
appmenu-check-for-updates = &檢查更新…
appmenu-open-in-browser = &在瀏覽器中打開…
appmenu-quit = &退出
appmenu-settings = &設置
dialog-generic-error = 錯誤
dialog-generic-info = 資訊
dialog-update-check-failed =
    檢查更新失敗：
    
    { $error }
dialog-update-failed-title = 自動更新失敗
dialog-update-manually-prompt =
    自動更新到版本 { $version } 失敗：
    
    { $error }
    
    您想手動更新嗎？
dialog-update-message =
    版本 { $version } 可供下載。
    
    您想下載嗎？
dialog-update-no-update = 沒有可用的更新。
dialog-update-title = 有可用的更新
error-config-write-error =
    無法寫入配置文件：
    
    { $error }
error-failed-to-install-webview =
    無法安裝 WebView：
    
    { $error }
    
    請手動安裝。
error-invalid-server-url =
    無效的遠程服務器 URL：
    { $url }
    
    URL 必須以 "http" 開頭。
    檢查設置。
helpmenu = &幫助
helpmenu-documentation = &文檔
helpmenu-memos-documentation = Memos 文檔
helpmenu-memos-release-notes = Memos 發佈說明
helpmenu-memos-version = Memos 版本
helpmenu-memospot-version = &Memospot 版本
helpmenu-release-notes = &發佈說明
helpmenu-report-issue = &報告問題…
panic-backup-directory-is-a-file =
    備份目錄存在為文件！
    { $dir }
panic-backup-directory-is-not-writable =
    備份目錄不可寫入！
    { $dir }
    { $error }
panic-config-error =
    請手動修復配置文件
    並重新啟動應用程式。
panic-config-is-not-a-file =
    提供的配置路徑是目錄。
    它必須是文件！
    { $path }
panic-config-is-not-writable =
    配置文件不可寫入！
    { $file }
    { $error }
panic-config-parse-error = 解析配置文件時發生致命錯誤
panic-config-unable-to-backup = 無法備份當前配置文件
panic-config-unable-to-create = 無法創建配置文件
panic-config-unable-to-reset = 無法重置配置文件
panic-data-directory-is-a-file =
    數據目錄存在為文件！
    { $dir }
panic-data-directory-is-not-writable =
    數據目錄不可寫入！
    { $dir }
    { $error }
panic-database-file-is-not-writable =
    數據庫文件不可寫入！
    { $file }
    { $error }
panic-failed-to-close-database-connection = 無法關閉數據庫連接
panic-failed-to-connect-to-database = 無法連接到數據庫
panic-failed-to-create-data-directory =
    無法創建數據目錄！
    { $dir }
panic-failed-to-run-database-migrations =
    無法運行數據庫遷移：
    { $error }
panic-failed-to-spawn-memos = 無法啟動 Memos
panic-log-config-reset-error =
    無法重置日誌配置文件：
    { $file }
    請刪除它並重新啟動應用程式。
panic-log-config-write-error =
    無法寫入日誌配置文件：
    { $file }
panic-orphaned-server-unterminable = 上一次執行的 Memos 伺服器仍在執行且無法停止！
    連接埠：{ $port }
    PID：{ $pid }
    執行檔：{ $executable }
    設定：{ $config }

    請手動停止該程序，然後重新啟動 Memospot。
    已阻止在同一個資料庫上啟動第二個伺服器。
panic-portpicker-error = 無法找到可用的端口來綁定 Memos！
panic-unable-to-create-backup-directory =
    無法創建備份目錄！
    { $dir }
panic-unable-to-find-memos-binary = 無法找到 Memos 服務器二進制文件！
panic-unable-to-resolve-custom-binary-path =
    無法解析自定義 Memos 二進制文件路徑！
    { $path }

    確保該路徑存在為文件，或刪除
    設置 `memos.binary_path` 以使用默認二進制搜索。
panic-unable-to-resolve-custom-data-directory =
    無法解析自定義 Memos 數據目錄！
    { $dir }
    
    確保該路徑存在為目錄，或刪除
    設置 `memos.data` 以使用默認數據路徑。
prompt-config-error-message =
    無法解析配置文件：
    
    { $error }
    
    是否重置配置文件？
    （將創建備份。）
prompt-config-error-title = 配置錯誤
prompt-install-webview-message =
    此應用程式需要 *WebView* 才能運行，
    但在此系統上不可用！
    
    您想安裝它嗎？
prompt-install-webview-title = WebView 錯誤
viewmenu = &查看
viewmenu-developer-tools = &開發者工具
viewmenu-new-window = 新視窗
viewmenu-refresh = &刷新
viewmenu-reload-view = 重新&加載
viewmenu-reset-zoom = &重設縮放
viewmenu-toggle-menu-bar = &隱藏菜單欄
viewmenu-zoom-in = 放大(&I)
viewmenu-zoom-out = 縮小(&O)
warn-failed-to-backup-database =
    備份數據庫失敗：
    
    { $error }
warn-unmanaged-memos-responder = 上一個連接埠上已有一個 Memos 伺服器在執行！
    上一個連接埠：{ $prev_port }
    新連接埠：{ $new_port }

    Memospot 將使用新的連接埠。
    如果另一個伺服器共用此資料庫，請將其停止；否則請更新固定到舊連接埠的用戶端。
windowmenu = &窗口
