appmenu = &应用程序
appmenu-browse-data-directory = 浏览数据目录…
appmenu-browse-downloads-directory = 浏览下载目录…
appmenu-check-for-updates = 检查更新…
appmenu-open-in-browser = 在浏览器中打开…
appmenu-quit = &退出
appmenu-settings = &设置
dialog-generic-error = 错误
dialog-generic-info = 信息
dialog-update-check-failed =
    检查更新失败：
    
    { $error }
dialog-update-failed-title = 自动更新失败
dialog-update-manually-prompt =
    自动更新到版本 { $version }失败：
    
    { $error }
    
    您想手动更新吗？
dialog-update-message =
    版本 { $version } 可供下载。
    
    您想要下载吗？
dialog-update-no-update = 无可用更新。
dialog-update-title = 可用更新
error-config-write-error =
    写入配置文件失败：
    
    { $error }
error-failed-to-install-webview =
    无法安装 WebView:
    
    { $error }
    
    请手动安装它。
error-invalid-server-url =
    无效的远程服务器 URL：
    { $url }
    
    URL必须以“http”开头。
    请检查设置。
helpmenu = 帮助
helpmenu-documentation = 文档
helpmenu-memos-documentation = Memos 文档
helpmenu-memos-release-notes = Memos 发布说明
helpmenu-memos-version = Memos 版本
helpmenu-memospot-version = &Memospot 版本
helpmenu-release-notes = &发布说明
helpmenu-report-issue = &报告问题…
panic-backup-directory-is-a-file =
    备份目录作为文件存在！
    { $dir }
panic-backup-directory-is-not-writable =
    备份目录不可写!
    { $dir }
    { $error }
panic-config-error =
    请手动修复配置文件
    并重启应用程序。
panic-config-is-not-a-file =
    提供的配置路径是一个目录。
    它必须是一个文件！
    { $path }
panic-config-is-not-writable =
    配置文件不可写！
    { $file }
    { $error }
panic-config-parse-error = 解析配置文件时发生严重错误
panic-config-unable-to-backup = 备份当前配置文件失败
panic-config-unable-to-create = 无法创建配置文件
panic-config-unable-to-reset = 无法重置配置文件
panic-data-directory-is-a-file =
    数据目录作为文件存在！
    { $dir }
panic-data-directory-is-not-writable =
    数据目录不可写!
    { $dir }
    { $error }
panic-database-file-is-not-writable =
    数据库文件不可写！
    { $file }
    { $error }
panic-failed-to-close-database-connection = 关闭数据库连接失败
panic-failed-to-connect-to-database = 无法连接到数据库
panic-failed-to-create-data-directory =
    创建数据目录失败！
    { $dir }
panic-failed-to-run-database-migrations =
    无法运行数据库迁移:
    { $error }
panic-failed-to-spawn-memos = 啟動 Memos 失敗
panic-log-config-reset-error =
    重置日志配置文件失败：
    { $file }
    请删除它并重启应用程序。
panic-log-config-write-error =
    写入日志配置文件失败：
    { $file }
panic-orphaned-server-unterminable = 上一次运行的 Memos 服务器仍在运行且无法停止！
    端口：{ $port }
    PID：{ $pid }
    可执行文件：{ $executable }
    配置：{ $config }

    请手动停止该进程，然后重新启动 Memospot。
    已阻止在同一数据库上启动第二个服务器。
panic-portpicker-error = 找不到可绑定Memos的自由端口！
panic-unable-to-create-backup-directory =
    无法创建备份目录！
    { $dir }
panic-unable-to-find-memos-binary = 找不到 Memos 服务器二进制！
panic-unable-to-resolve-custom-binary-path =
    无法解析自定义 Memos 二进制文件路径！
    { $path }

    确保路径作为文件存在，或删除
    设置 `memos.binary_path` 以使用默认二进制搜索。
panic-unable-to-resolve-custom-data-directory =
    无法解析自定义Memos 数据目录！
    { $dir }
    
    确保路径作为目录存在，或删除
    设置 `memos.data` 以使用默认数据路径。
prompt-config-error-message =
    解析配置文件失败：
    
    { $error }
    
    重置配置文件？
    (将创建备份)
prompt-config-error-title = 配置错误
prompt-install-webview-message =
    此应用程序*需要* WebView 才能运行，
    而该系统上不可用！
    
    您是否希望安装它？
prompt-install-webview-title = WebView 错误
viewmenu = &查看
viewmenu-developer-tools = 开发者工具
viewmenu-new-window = 新建窗口
viewmenu-refresh = &刷新
viewmenu-reload-view = Re&load
viewmenu-reset-zoom = 重置缩放(&R)
viewmenu-toggle-menu-bar = 隐藏菜单栏(&O)
viewmenu-zoom-in = 放大(&I)
viewmenu-zoom-out = 缩小(&O)
warn-failed-to-backup-database =
    备份数据库失败：
    
    { $error }
warn-unmanaged-memos-responder = 上一个端口上已有一个 Memos 服务器在运行！
    上一个端口：{ $prev_port }
    新端口：{ $new_port }

    Memospot 将使用新端口。
    如果另一个服务器共享此数据库，请将其停止；否则请更新固定到旧端口的客户端。
windowmenu = 窗口
