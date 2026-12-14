appmenu = &Приложение
appmenu-browse-data-directory = &Просмотреть каталог данных…
appmenu-browse-downloads-directory = &Просмотреть каталог загрузок…
appmenu-check-for-updates = &Проверить наличие обновлений…
appmenu-open-in-browser = &Открыть в браузере…
appmenu-quit = &Выйти
appmenu-settings = &Настройки
dialog-generic-error = Ошибка
dialog-generic-info = Информация
dialog-update-check-failed =
    Не удалось проверить наличие обновлений:
    
    { $error }
dialog-update-failed-title = Автообновление не удалось
dialog-update-manually-prompt =
    Не удалось автоматически обновиться до версии { $version }:
    
    { $error }
    
    Хотите обновить вручную?
dialog-update-message =
    Версия { $version } доступна для загрузки.
    
    Хотите её загрузить?
dialog-update-no-update = Обновление недоступно.
dialog-update-title = Доступно обновление
error-config-write-error =
    Не удалось записать файл конфигурации:
    
    { $error }
error-failed-to-install-webview =
    Не удалось установить WebView:
    
    { $error }
    
    Пожалуйста, установите его вручную.
error-invalid-server-url =
    Недопустимый URL удалённого сервера:
    { $url }
    
    URL должен начинаться с "http".
    Проверьте настройки.
helpmenu = &Помощь
helpmenu-documentation = &Документация
helpmenu-memos-documentation = Документация Memos
helpmenu-memos-release-notes = Примечания к выпуску Memos
helpmenu-memos-version = Версия Memos
helpmenu-memospot-version = &Версия Memospot
helpmenu-release-notes = &Примечания к выпуску
helpmenu-report-issue = &Сообщить об ошибке…
panic-backup-directory-is-a-file =
    Каталог резервной копии существует как файл!
    { $dir }
panic-backup-directory-is-not-writable =
    Каталог резервной копии недоступен для записи!
    { $dir }
    { $error }
panic-config-error =
    Пожалуйста, исправьте файл конфигурации
    вручную и перезапустите приложение.
panic-config-is-not-a-file =
    Указанный путь конфигурации является каталогом.
    Он должен быть файлом!
    { $path }
panic-config-is-not-writable =
    Файл конфигурации недоступен для записи!
    { $file }
    { $error }
panic-config-parse-error = Фатальная ошибка при разборе файла конфигурации
panic-config-unable-to-backup = Не удалось создать резервную копию текущего файла конфигурации
panic-config-unable-to-create = Не удалось создать файл конфигурации
panic-config-unable-to-reset = Не удалось сбросить файл конфигурации
panic-data-directory-is-a-file =
    Каталог данных существует как файл!
    { $dir }
panic-data-directory-is-not-writable =
    Каталог данных недоступен для записи!
    { $dir }
    { $error }
panic-database-file-is-not-writable =
    Файл базы данных недоступен для записи!
    { $file }
    { $error }
panic-failed-to-close-database-connection = Не удалось закрыть соединение с базой данных
panic-failed-to-connect-to-database = Не удалось подключиться к базе данных
panic-failed-to-create-data-directory =
    Не удалось создать каталог данных!
    { $dir }
panic-failed-to-run-database-migrations =
    Не удалось выполнить миграции базы данных:
    { $error }
panic-failed-to-spawn-memos = Не удалось запустить Memos
panic-log-config-reset-error =
    Не удалось сбросить файл конфигурации журнала:
    { $file }
    Пожалуйста, удалите его и перезапустите приложение.
panic-log-config-write-error =
    Не удалось записать файл конфигурации журнала:
    { $file }
panic-orphaned-server-unterminable = Сервер Memos из предыдущего запуска всё ещё работает и не может быть остановлен!
    Порт: { $port }
    PID: { $pid }
    Исполняемый файл: { $executable }
    Конфигурация: { $config }

    Остановите этот процесс вручную и перезапустите Memospot.
    Запуск второго сервера с той же базой данных был предотвращён.
panic-portpicker-error = Не удалось найти свободный порт для привязки Memos!
panic-unable-to-create-backup-directory =
    Не удалось создать каталог резервной копии!
    { $dir }
panic-unable-to-find-memos-binary = Не удалось найти исполняемый файл сервера Memos!
panic-unable-to-resolve-custom-binary-path =
    Не удалось разрешить пользовательский путь к исполняемому файлу Memos!
    { $path }

    Убедитесь, что путь существует как файл, или удалите
    настройку `memos.binary_path`, чтобы использовать стандартный поиск исполняемых файлов.
panic-unable-to-resolve-custom-data-directory =
    Не удалось разрешить пользовательский каталог данных Memos!
    { $dir }
    
    Убедитесь, что путь существует как каталог, или удалите
    настройку `memos.data`, чтобы использовать путь по умолчанию.
prompt-config-error-message =
    Не удалось разобрать файл конфигурации:
    
    { $error }
    
    Сбросить файл конфигурации?
    (Будет создана резервная копия.)
prompt-config-error-title = Ошибка конфигурации
prompt-install-webview-message =
    WebView *обязателен* для работы этого приложения,
    и он недоступен на этой системе!
    
    Хотите его установить?
prompt-install-webview-title = Ошибка WebView
viewmenu = &Просмотр
viewmenu-developer-tools = &Инструменты разработчика
viewmenu-new-window = &Новое окно
viewmenu-refresh = &Обновить
viewmenu-reload-view = Перезагрузить
viewmenu-reset-zoom = &Сбросить масштаб
viewmenu-toggle-menu-bar = &Скрыть панель меню
viewmenu-zoom-in = Увеличить
viewmenu-zoom-out = Уменьшить
warn-failed-to-backup-database =
    Не удалось создать резервную копию базы данных:
    
    { $error }
warn-unmanaged-memos-responder = На предыдущем порту уже работает сервер Memos!
    Предыдущий порт: { $prev_port }
    Новый порт: { $new_port }

    Memospot будет использовать новый порт.
    Если другой сервер использует эту же базу данных, остановите его; иначе обновите клиенты, привязанные к старому порту.
windowmenu = &Окно
