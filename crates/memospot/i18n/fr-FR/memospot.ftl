appmenu = &Application
appmenu-browse-data-directory = &Parcourir le répertoire de données…
appmenu-browse-downloads-directory = &Parcourir le répertoire des téléchargements…
appmenu-check-for-updates = &Vérifier les mises à jour…
appmenu-open-in-browser = &Ouvrir dans le navigateur…
appmenu-quit = &Quitter
appmenu-settings = &Paramètres
dialog-generic-error = Erreur
dialog-generic-info = Information
dialog-update-check-failed =
    Échec de la vérification des mises à jour :
    
    { $error }
dialog-update-failed-title = La mise à jour automatique a échoué
dialog-update-manually-prompt =
    Échec de la mise à jour automatique vers la version { $version }:
    
    { $error }
    
    Souhaitez-vous mettre à jour manuellement ?
dialog-update-message =
    La version { $version } est disponible en téléchargement.
    
    Voulez-vous la télécharger ?
dialog-update-no-update = Aucune mise à jour disponible.
dialog-update-title = Mise à jour disponible
error-config-write-error =
    Impossible d'écrire le fichier de configuration :
    
    { $error }
error-failed-to-install-webview =
    Impossible d'installer WebView :
    
    { $error }
    
    Veuillez l'installer manuellement.
error-invalid-server-url =
    URL de serveur distant invalide :
    { $url }
    
    URL doit commencer par "http".
    Vérifiez les paramètres.
helpmenu = &Aide
helpmenu-documentation = &Documentation
helpmenu-memos-documentation = Documentation Memos
helpmenu-memos-release-notes = Notes de version Memos
helpmenu-memos-version = Version des mémos
helpmenu-memospot-version = Version &Memospot
helpmenu-release-notes = &Notes de version
helpmenu-report-issue = &Signaler un problème…
panic-backup-directory-is-a-file =
    Le répertoire de sauvegarde existe en tant que fichier !
    { $dir }
panic-backup-directory-is-not-writable =
    Le répertoire de sauvegarde n'est pas accessible en écriture !
    { $dir }
    { $error }
panic-config-error =
    Veuillez corriger le fichier de configuration
    manuellement et redémarrer l'application.
panic-config-is-not-a-file =
    Le chemin de configuration fourni est un répertoire.
    Ce doit être un fichier !
    { $path }
panic-config-is-not-writable =
    Le fichier de configuration n'est pas accessible en écriture !
    { $file }
    { $error }
panic-config-parse-error = Erreur fatale lors de l'analyse du fichier de configuration
panic-config-unable-to-backup = Échec de la sauvegarde du fichier de configuration actuel
panic-config-unable-to-create = Impossible de créer le fichier de configuration
panic-config-unable-to-reset = Impossible de réinitialiser le fichier de configuration
panic-data-directory-is-a-file =
    Le répertoire des données existe en tant que fichier !
    { $dir }
panic-data-directory-is-not-writable =
    Le répertoire des données n'est pas accessible en écriture !
    { $dir }
    { $error }
panic-database-file-is-not-writable =
    Le fichier de la base de données n'est pas accessible en écriture !
    { $file }
    { $error }
panic-failed-to-close-database-connection = Impossible de fermer la connexion à la base de données
panic-failed-to-connect-to-database = Impossible de se connecter à la base de données
panic-failed-to-create-data-directory =
    Impossible de créer le répertoire des données!
    { $dir }
panic-failed-to-run-database-migrations =
    Impossible d'exécuter les migrations de la base de données :
    { $error }
panic-failed-to-spawn-memos = Échec de l'apparition des mémos
panic-log-config-reset-error =
    Impossible de réinitialiser le fichier de configuration du journal :
    { $file }
    Veuillez le supprimer et redémarrer l'application.
panic-log-config-write-error =
    Impossible d'écrire le fichier de configuration du journal :
    { $file }
panic-orphaned-server-unterminable = Un serveur Memos d'une exécution précédente est toujours en cours d'exécution et n'a pas pu être arrêté !
    Port : { $port }
    PID : { $pid }
    Exécutable : { $executable }
    Configuration : { $config }

    Arrêtez ce processus manuellement, puis redémarrez Memospot.
    Le démarrage d'un second serveur sur la même base de données a été empêché.
panic-portpicker-error = Impossible de trouver un port libre auquel lier les mémos !
panic-unable-to-create-backup-directory =
    Impossible de créer le répertoire de sauvegarde!
    { $dir }
panic-unable-to-find-memos-binary = Impossible de trouver le binaire du serveur Memos !
panic-unable-to-resolve-custom-binary-path =
    Échec de la résolution du chemin du binaire Memos personnalisé!
    { $path }

    Assurez-vous que le chemin existe en tant que fichier, ou supprimez le paramètre
    `memos.binary_path` pour utiliser la recherche par défaut du binaire.
panic-unable-to-resolve-custom-data-directory =
    Échec de la résolution du répertoire de données des mémos personnalisés!
    { $dir }
    
    Assurez-vous que le chemin existe en tant que répertoire, ou supprimez le paramètre
    `memos.data` pour utiliser le chemin de données par défaut.
prompt-config-error-message =
    Impossible d'analyser le fichier de configuration :
    
    { $error }
    
    Réinitialiser le fichier de configuration ?
    (Une sauvegarde sera créée.)
prompt-config-error-title = Erreur de configuration
prompt-install-webview-message =
    Une WebView est *nécessaire* pour que cette application fonctionne sur
    et n'est pas disponible sur ce système !
    
    Voulez-vous l'installer ?
prompt-install-webview-title = Erreur WebView
viewmenu = &Voir
viewmenu-developer-tools = &Outils de développement
viewmenu-new-window = &Nouvelle fenêtre
viewmenu-refresh = &Rafraîchir
viewmenu-reload-view = Re&load
viewmenu-reset-zoom = &Réinitialiser le zoom
viewmenu-toggle-menu-bar = &Cacher la barre de menu
viewmenu-zoom-in = Zoom &avant
viewmenu-zoom-out = Zoom &arrière
warn-failed-to-backup-database =
    Échec de la sauvegarde de la base de données :
    
    { $error }
warn-unmanaged-memos-responder = Un serveur Memos est déjà en cours d'exécution sur le port précédent !
    Port précédent : { $prev_port }
    Nouveau port : { $new_port }

    Memospot utilisera le nouveau port.
    Si l'autre serveur partage cette base de données, arrêtez-le ; sinon mettez à jour les clients liés à l'ancien port.
windowmenu = &Fenêtre
