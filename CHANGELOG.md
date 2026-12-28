# Historique des versions

## 1.9.0 (28/12/2026), version d'essai

- Fonction réservée à l'administrateur, masquée par défaut.

## 1.8.2 (28/12/2026), rechercher dans l'Historique

- Historique & rapports : champ de recherche dans toutes les colonnes, avec mise à jour pendant la saisie.
- Critères par colonne (tâche, source, destination, date, fichiers, volume, durée, résultat, origine, mode, empreinte), reliés par ET sur une ligne et par OU entre les lignes. La recherche est aussi écrite en toutes lettres.
- Correctif : sur un écran peu haut, les boutons du rapport étaient hors d'atteinte. La page défile maintenant.
- Contient le correctif des droits NTFS de la 1.8.1, qui n'a pas été publiée séparément.

## 1.8.1 (28/12/2026), droits NTFS fidèles

Option « Copier les droits NTFS (ACL) » :

- Correctif : un fichier dont l'héritage est bloqué perdait ce blocage et reprenait les droits du dossier de destination. Il garde maintenant exactement ses droits.
- Correctif : les droits des dossiers n'étaient pas copiés. Ils le sont, avant leurs fichiers.
- Le premier dossier (ou fichier) copié garde les droits qu'il avait sur la source, même si la destination est plus ouverte. Le dossier de destination choisi n'est pas modifié.
- Un fichier restreint est réservé à l'utilisateur dès sa création, donc jamais lisible par d'autres pendant la copie.
- Des droits qui ne peuvent pas être reproduits sont une erreur visible dans le journal et le rapport, et non plus un simple message.
- Relancer la tâche corrige les droits d'une copie faite par une version précédente, même si les fichiers sont identiques.
- Le propriétaire et l'audit ne sont pas copiés (ils exigent les droits administrateur). Destination FAT32 ou exFAT : avertissement dans le journal.

## 1.8.0 (28/12/2026), copier les fichiers ouverts

- Carte MODE : option « Copier les fichiers ouverts ». Un fichier verrouillé par un autre programme (Outlook, base de données…) est copié depuis un cliché instantané Windows (VSS) du disque source, puis vérifié par empreinte. Le cliché est supprimé à la fin.
- Droits administrateur demandés une seule fois par copie, et seulement si un fichier verrouillé est rencontré. Fidelis Copy lui-même continue avec les droits ordinaires.
- Fonctionne vers une ou plusieurs destinations, vers un serveur (SFTP, WebDAV, FTPS, FTP) et dans une archive .zip ou .7z. Journal, rapport et CSV indiquent l'heure du cliché.
- Un fichier verrouillé ne fait plus échouer toute une archive : il est signalé et le reste est archivé.
- Mode Déplacer : un fichier ouvert est copié, mais sa source est toujours conservée.
- Planification : option « Droits administrateur ». Ligne de commande : --open-files et --no-open-files. Stratégie de groupe : imposer ou interdire la fonction.
- Limites : disques locaux NTFS uniquement (ni partage réseau, ni FAT32 ou exFAT).
- Correctif : deux copies de même nom démarrées dans la même seconde (plusieurs destinations) pouvaient partager le même dossier de journal ; l'une disparaissait alors de l'Historique. Chaque copie a désormais toujours le sien.
- Correctif : en ligne de commande, --to "distant://connexion/dossier" créait un dossier local au lieu d'envoyer sur le serveur.

## 1.7.2 (27/12/2026), installer la mise à jour depuis les Paramètres

- Paramètres, carte MISES À JOUR : quand « Vérifier maintenant » trouve une version plus récente, les boutons « Oui, installer la version X » (téléchargement avec progression, empreinte SHA-256 contrôlée, puis installation) et « Nouveautés » apparaissent à côté. Jusqu'ici, la carte annonçait seulement la version ; l'installation n'était possible que depuis le bandeau de l'écran principal.
- Le bouton du bandeau s'appelle désormais « Oui, installer la mise à jour ».

## 1.7.1 (27/12/2026), retrouver les copies dans l'Historique

- Historique : destination affichée sous le nom de chaque copie, étiquette d'origine (FILE D'ATTENTE, PLANIFIÉE, COMMANDE ; rien pour une copie lancée à la main) et filtre Toutes / Manuelles / File d'attente / Planifiées.
- File d'attente : résultat explicite pour chaque copie (« 67 fichier(s) copié(s) », « 12 copié(s) · 40 déjà à jour », « déjà à jour », « simulation : rien n'est copié ») et bouton « Rapport » qui ouvre directement son journal dans l'Historique.
- Les nouvelles planifications sont marquées comme telles (option --planifiee de fidelisc run) ; une planification existante est marquée dès qu'elle est réenregistrée.

## 1.7.0 (27/12/2026), plusieurs destinations, file d'attente et listes d'exclusion

- Plusieurs destinations à la fois : « AUTRE DESTINATION + Dossier / + Serveur » ajoute jusqu'à 4 destinations (dossiers, clés USB, partages réseau, NAS ou cloud). Les copies tournent en parallèle quand les destinations sont sur des supports différents ; chacune est vérifiée et a son propre journal, rapport et email. Le mode Déplacer reste limité à une destination.
- File d'attente : bouton « + File » sur l'écran Nouvelle copie et sur chaque tâche enregistrée, même pendant une copie. Exécution une par une ou en parallèle (jamais deux copies sur le même disque : « attente du disque »), ordre modifiable, file conservée à la fermeture. À la fin de la file : ne rien faire, mettre en veille ou éteindre le PC (après 60 s, annulable).
- Listes d'exclusion enregistrées : quatre listes fournies (Système Windows, Temporaires, Développement, Médias lourds) et listes personnelles dans Paramètres, un motif par ligne. On les coche par tâche dans la carte MODE ; une liste modifiée vaut pour toutes les tâches qui l'utilisent. « Autres motifs » garde les exclusions propres à une tâche.
- Fenêtre adaptative : la colonne de réglages et la carte PROGRESSION défilent, les boutons « Lancer » restent toujours visibles ; sous 1200 px de large, le menu de gauche n'affiche que les icônes ; marges réduites sur les écrans peu hauts. Taille minimale 960 × 560.
- Ligne de commande : --to répétable (plusieurs destinations) et --exclude-list <nom> ; les tâches enregistrées et planifiées utilisent leurs destinations et listes d'exclusion.

## 1.6.1 (24/12/2026), archive vers un serveur

- Copie en archive vers un NAS ou un cloud (destination « Serveur… » : SFTP, WebDAV, FTPS, FTP) : l'archive est créée et vérifiée dans un dossier temporaire du PC, puis envoyée ; l'empreinte SHA-256 de chaque morceau est contrôlée sur le serveur avant d'être validée (ligne ENVOI du journal). En cas d'échec ou d'arrêt, les morceaux déjà envoyés sont retirés. Simulation et revérification fonctionnent aussi vers le serveur. Jusqu'ici, l'archive vers un serveur était refusée.

## 1.6.0 (24/12/2026), archive, clé USB portable et mises à jour

- Destination en archive : bouton « Archive… » à côté de « Serveur… ». Formats ZIP et 7z, et RAR si WinRAR est installé sur le PC. Compression Rapide / Normale / Maximale, nom de l'archive, mot de passe facultatif (AES-256 ; en 7z et RAR la liste des fichiers est aussi chiffrée), découpage en morceaux de 650 Mo, 4 Go ou 25 Go. L'archive est relue et chaque fichier comparé à l'original par son empreinte ; « Revérifier la destination » fonctionne aussi sur une archive.
- Les fichiers déjà compressés (photos, vidéos, musique, archives, documents Office) sont stockés tels quels dans l'archive : la création est environ dix fois plus rapide sur ce type de données.
- « ⓘ DES INFORMATIONS SONT PRÉSENTES » à côté de DESTINATION quand le dossier choisi contient déjà des fichiers (local, clé USB, réseau, serveur), avec le détail en infobulle ; dans la fenêtre « Serveur… », la mention complète à côté de la connexion et les fichiers présents listés en gris avec leur taille.
- Fenêtre « Serveur… » : quand un dossier est introuvable, le message explique que le chemin saisi est ajouté au dossier de base de la connexion et affiche le chemin complet sur le serveur.
- « Copier Fidelis sur la clé USB » (menu de gauche, en orange) : copie fidelis.exe, fidelisc.exe, le manuel et la licence dans le dossier FidelisCopy de la clé, vérifiés par SHA-256. Lancé depuis la clé, Fidelis Copy fonctionne en mode portable (paramètres, tâches et journaux sur la clé).
- Mises à jour : option « Rechercher les mises à jour sur GitHub » dans Paramètres (une fois par jour au plus) et bouton « Vérifier maintenant ». Bandeau « Nouvelle version disponible » avec « Télécharger et installer » : l'installeur est contrôlé par SHA-256 avant d'être lancé, refusé s'il diffère. Nouvelle stratégie de groupe « Désactiver la recherche des mises à jour sur GitHub ».
- Infobulles sur les entrées du menu de gauche.

## 1.5.0 (24/12/2026), durée réaliste en simulation

- Simulation : test de vitesse réel de 3 à 5 secondes (écriture puis relecture sans cache d'un fichier test d'au plus 256 Mo sur la destination, coût des petits fichiers, lecture des sources, vitesse de l'empreinte), puis durée estimée de la vraie copie, vérification comprise. Aussi vers un NAS ou un cloud (SFTP, WebDAV, FTPS, FTP). Le fichier test est supprimé aussitôt.
- Type de support reconnu et affiché : disque dur, SSD, SSD NVMe, disque ou SSD USB, clé USB, carte mémoire, RAM disk ou disque virtuel, lecteur réseau, serveur distant (avec le nom du modèle quand Windows le donne).
- Durée estimée dans la carte DURÉE, le résultat, le journal (ligne ESTIMATION) et le rapport HTML.
- Liste des sources : au survol, elle s'agrandit en superposition jusqu'en bas de la carte Mode, et reprend sa taille quand la souris la quitte (ou avec « Réduire »).
- Carte DÉBIT en simulation : débit moyen estimé de la vraie copie, cohérent avec la durée affichée (et non plus la vitesse d'analyse).
- Liste des sources : taille réelle de chaque dossier, et tri « ↕ Trier » (nom A→Z, Z→A, taille décroissante ou croissante).
- Aide en ligne : titres de rubrique sur un bandeau jaune, une ligne vide entre les paragraphes et les étapes.

## 1.4.2 (23/12/2026), connexions

- Connexions SFTP / WebDAV / FTPS / FTP : dès qu'un champ est rempli (serveur, utilisateur, mot de passe, dossier, clé), les autres types sont grisés ; les réglages d'un type ne se retrouvent plus dans les autres. « Changer de type » vide les champs (mot de passe à ressaisir) pour en choisir un autre.

## 1.4.1 (21/12/2026), correctifs

- Bandeaux de titre : la hauteur suit maintenant le contenu, les boutons (« Ajouter une connexion », « Ajouter un compte »…) sont centrés dans le bandeau sur toutes les cartes, avec un écart régulier avant le contenu.
- Email d'essai : l'adresse saisie est mémorisée pour chaque compte (y compris le compte imposé par GPO) au lieu de revenir à l'adresse d'expédition.

## 1.4.0 (21/12/2026), place disponible et clé USB

- Garde-fou d'espace : au lancement (copie réelle et simulation), ce qui sera vraiment écrit est comparé à la place libre de la destination, avec une marge de sécurité. Si cela ne tient pas, rien n'est écrit et une fenêtre indique à copier / libre / il manque. NAS : espace demandé au serveur (SFTP avec « df », WebDAV avec quota RFC 4331), sinon « non vérifiable ».
- Taille totale des sources sous la liste (octets, Ko, Mo, Go, To) et nombre de fichiers ; flèche vers la destination ; jauge d'espace libre à côté de DESTINATION.
- Clé USB : badge à côté de DESTINATION ; au lancement, choix « copier sans rien effacer » ou « effacer toute la clé, puis copier » (phrase « EFFACER F: » à taper, refusé si une source est sur la clé, disques USB externes exclus, noté au journal).
- Bandeaux de titre jaune pâle sur les cartes ; modes en pictogrammes répartis sur la largeur (nom en infobulle) ; bouton soleil / lune pour le thème.
- Toutes les fenêtres se ferment par une croix ✕ ou la touche Échap.
- Ligne de commande : ligne « ESPACE » affichée, code de retour 1 si la place manque.

## 1.3.0 (21/12/2026), rapport par email

- Nouveau : envoi du rapport par email à la fin d'une tâche (interface, planification, ligne de commande) : jamais, toujours, ou seulement en cas d'erreur. Résumé dans le message ; rapport HTML et ZIP scellé en pièces jointes (au-delà de 20 Mo, seul le rapport HTML est joint et l'email le signale). Une simulation n'envoie rien ; un échec d'envoi n'annule jamais la copie et est noté dans `envoi-email.txt`.
- Paramètres › Comptes d'envoi d'email : modèles Gmail, Infomaniak, Orange, Nordnet, Microsoft 365, Exchange / relais, Autre ; SSL/TLS, STARTTLS ou relais sans chiffrement ; email d'essai ; mot de passe dans le Gestionnaire d'identification de Windows.
- Sécurité des envois : domaines autorisés ; tout envoi vers une autre adresse doit être autorisé dans la tâche avec le mot de passe interne (masqué, seule son empreinte SHA-256 est conservée). Changer les destinataires annule l'autorisation.
- Stratégies de groupe : serveur d'envoi, destinataires, moment de l'envoi, domaines autorisés et mot de passe interne imposables (sous-dossier « Envoi du rapport par email »).
- Sources : champ de recherche rapide par nom de fichier ou de dossier ; liste plus haute, qui s'agrandit avec la fenêtre.
- Paramètres : page défilante.
- Manuel : nouveau chapitre 9 « Recevoir le rapport par email, en toute sécurité ».

## 1.2.0 (21/12/2026), ergonomie

- Titres des cartes plus grands et en gras ; SOURCES et DESTINATION en turquoise.
- Destination sur toute la largeur de la carte, boutons « Parcourir » et « Serveur… » en dessous.
- « Parcourir » ouvre l'explorateur sur le dossier déjà saisi ; s'il est introuvable, une fenêtre le signale et propose le disque C:.
- Sources : repère visuel dossier (turquoise, « avec tout son contenu ») ou fichier (orange, avec sa taille).
- Utilisation du processeur : bouton vert pour Discret, orange pour Équilibré, rouge pour Maximal.
- Messages d'erreur et demandes en bas à droite : rouges, précédés de ⚠ et clignotants.
- Aide : logo Slint réduit et discret à droite de « À propos ».

## 1.1.0 (20/12/2026), destinations distantes

- Nouveau : copie vers un serveur. SFTP (NAS Synology ou QNAP, serveur Linux), WebDAV sur HTTPS (Infomaniak kDrive, Nextcloud, Synology WebDAV Server), FTPS et FTP non chiffré (signalé en rouge).
- Paramètres › Connexions : créer, tester, modifier, supprimer. Le mot de passe va dans le Gestionnaire d'identification de Windows, jamais dans les fichiers, journaux ou rapports. Clé SSH du serveur et certificat auto-signé mémorisés à la première connexion (« Faire confiance à ce serveur »), connexion refusée s'ils changent.
- Bouton « Serveur… » à côté de Destination : choix de la connexion et du dossier distant, création de dossier. Destination notée `distant://<connexion>/<dossier>`.
- Tous les modes vers un serveur : Différentielle (taille et date), Synchroniser (suppression distante des fichiers retirés de la source), Déplacer, Simulation, arrêt d'urgence avec effacement, revérification depuis l'historique.
- Vérification : empreinte SHA-256 calculée par le serveur en SFTP quand le compte peut exécuter des commandes, sinon fichier retéléchargé et recalculé. Envoi sous nom provisoire `.fidelis-tmp`, puis renommage. Reconnexion automatique sur coupure.
- Ligne de commande : `--to "distant://NAS Synology/Photos"` et `fidelisc connexions`.
- Correction importante (présente depuis la 1.0.0) : « + Fichiers », « + Dossier » et « Parcourir » pouvaient figer l'application sous Windows. La boîte « Ouvrir » tourne maintenant dans un thread à part, rattachée à la fenêtre principale. La compilation GitHub vérifie automatiquement sous Windows que l'interface reste active pendant chaque boîte.
- Durées de moins de 10 secondes affichées au dixième (« 7,9 s » au lieu de « 8 s » ou « 0 s »).
- Manuel : nouveau chapitre 8 « Copier vers un NAS, un cloud ou un serveur », exemple pas à pas Synology, réglages kDrive et Nextcloud, dépannage.

## 1.0.0 (20/12/2026), seconde série de correctifs

- Historique : colonnes à largeur fixe et chiffres alignés à droite, plus d'effet « zigzag ».
- Planification entièrement pilotée depuis Fidelis Copy : éditeur intégré (chaque jour, certains jours de la semaine, chaque mois, heure), activation ou désactivation, « Tester maintenant », suppression. Fidelis Copy écrit la définition complète de la tâche (XML) pour le Planificateur de tâches Windows, relit Windows après chaque action et signale tout écart (« Réparer… »). Une exécution manquée (PC éteint) est rattrapée au démarrage suivant.
- Correction : la revérification d'une copie où tout était déjà identique affichait « 0 fichiers conformes ». Ces fichiers sont maintenant comparés à l'original actuel.
- Correction : deux exécutions lancées dans la même seconde partageaient le même dossier de journal.
- Les quatre cartes (Débit, Durée, Fichiers, Erreurs) ont la même largeur.
- Progression : deux barres parallèles, verte pour la copie et orange pour la vérification, pleines toutes les deux à la fin d'une copie fidèle. En simulation, « Analyse » remplace « Copie » et la vérification reste vide.
- Une infobulle ne reste plus affichée quand son bouton disparaît (Pause → Lancer).

## 1.0.0 (20/12/2026), correctifs après le premier test Windows

- **Correction majeure** : la vérification sans cache échouait avec « Paramètre incorrect (os error 87) » pour tout fichier dont la taille n'est pas un multiple de 4 096 octets. La relecture reste maintenant alignée jusqu'à la fin du fichier.
- Correction : le volume affiché pouvait dépasser le total (« 1,4 Go sur 775,8 Mo ») quand des fichiers étaient en erreur.
- La vérification se fait sur le fichier temporaire, avant le renommage : la destination ne reçoit que des fichiers déjà vérifiés.
- Arrêt d'urgence (bouton rouge) avec trois choix : reprendre, arrêter et conserver, arrêter et effacer la copie partielle (les fichiers préexistants ne sont jamais effacés).
- Bouton bleu clair en mode simulation.
- Durée de la tâche : affichée dans l'interface, inscrite dans le journal, le rapport HTML et l'historique.
- Mode Déplacer : confirmation obligatoire « OUI JE VEUX DEPLACER » (interface) et `--oui-je-veux-deplacer` (ligne de commande).
- Planification : bouton Déplanifier, prochaine exécution affichée, suppression synchronisée avec le Planificateur de tâches Windows, nettoyage à la désinstallation, explication claire du rôle du Planificateur Windows.
- Nombre de copies simultanées calculé pour la machine affiché sous le sélecteur processeur.
- Infobulles sur tous les boutons, modes et options.
- Manuel PDF mis à jour (24 pages).
