# Resources — Cooling & Thunderobot Edition

Форк системного монитора [GNOME Resources](https://apps.gnome.org/app/org.gnome.Resources/) (`v51.0`, Rust + GTK 4 + Libadwaita) с поддержкой аппаратных кулеров `hwmon`, расширенного мониторинга температурных датчиков и прямого управления профилями питания и ШИМ охлаждения ноутбуков **Thunderobot 911X WildHunter G3XD (`NLXB` / BIOS `TP122`)**.

## Что добавлено в этом форке

- **Вкладка «Охлаждение» (`resources -t cooling`)** в боковом меню:
  - Графики оборотов всех `hwmon`-вентиляторов (**Кулер ЦП**, **Кулер GPU** и др.) в реальном времени с отображением текущего `ШИМ %`, активного режима (`Кривая` / `Авто` / `Ручной`) и максимальных оборотов RPM.
  - **Управление питанием и охлаждением Thunderobot** через Polkit-помощник `resources-cooling`:
    - Переключение профиля прошивки EC: `Тихий / Офисный (лимит ЦП 40 %)`, `Сбалансированный`, `Производительность` + сохранение профиля запуска (`/etc/thunderobot-power/startup-profile`).
    - Выбор режима кулеров: `Тихая кривая (thunderobot-fan)`, `Автоматический (прошивка EC)` или `Ручной (ШИМ %)` с раздельными ползунками `0–100 %` для ЦП и GPU. Выбранный режим и ручные проценты ШИМ сохраняются постоянно в `/etc/thunderobot-power/fan-state.json` и автоматически удерживаются службой `thunderobot-fan.service` после перезагрузки, выхода из сна и переключения профилей питания.
  - **Состояние платформы и все датчики температур**: статус аппаратного `Fan Boost`, текущая и пиковая частота ЦП, лимит Intel P-State и Turbo Boost, энергосбережение дискретного GPU (`D3cold`), температуры контроллера EC (ЦП/GPU), пакета и ядер ЦП (`coretemp`/`k10temp`), накопителя `NVMe` (общая и контроллер), адаптера `Wi-Fi` (`iwlwifi`) и зон материнской платы (`SEN1–SEN3`).
- **Вкладки «Процессор» и «Видеоадаптер»**:
  - Живой график оборотов **Кулера ЦП** и строка текущей частоты / лимита ЦП на странице «Процессор», а также вывод RPM в карточке бокового меню.
  - Живой график оборотов **Кулера GPU** на странице дискретного видеоадаптера + резервное чтение температуры GPU из EC, когда дискретная видеокарта спит.
- **Папка [`thunderobot/`](thunderobot/)**:
  - DKMS-модуль ядра `thunderobot_profile` (`1.3`), службы `thunderobot-power.service` и `thunderobot-fan.service` (тихая гистерезисная кривая кулеров) и скрипт быстрой установки `sudo ./thunderobot/install.sh`.

## Установка на Arch Linux / CachyOS

### 1. Из готового релиза (`.pkg.tar.zst`)

Скачайте пакет `resources-51.0-5-x86_64.pkg.tar.zst` из раздела [Releases](https://github.com/cajlat1kkk/resources-thunderobot/releases) и установите:

```sh
sudo pacman -U resources-51.0-5-x86_64.pkg.tar.zst
```

Чтобы системное обновление `pacman -Syu` не перезаписало пакет стандартной версией без вкладки охлаждения, можно добавить `IgnorePkg = resources` в `/etc/pacman.conf`.

### 2. Сборка пакета из исходников (`makepkg`)

```sh
git clone https://github.com/cajlat1kkk/resources-thunderobot.git
cd resources-thunderobot/packaging/arch
makepkg -si
```

### 3. Установка DKMS-драйвера и служб Thunderobot (для `911X WildHunter G3XD / NLXB TP122`)

```sh
sudo ./thunderobot/install.sh
```

*(На других ноутбуках и ПК вкладка «Охлаждение» и графики оборотов работают автоматически со стандартными драйверами Linux `/sys/class/hwmon/`).*

---

## Оригинальное описание Resources (Upstream v51.0)

Resources is a simple yet powerful monitor for your system resources and processes, written in Rust and using GTK 4 and libadwaita for its GUI. It’s capable of displaying usage and details of your CPU, memory, GPUs, NPUs, network interfaces and block devices. It’s also capable of listing and terminating running graphical applications as well as processes.

### Build Dependencies

- `glib-2.0` ≥ 2.66
- `gio-2.0` ≥ 2.66
- `gtk-4` ≥ 4.12
- `libadwaita-1` ≥ 1.8
- `meson`, `cargo`, `rust`, `appstream`, `polkit`

### Building Natively Using Meson

```sh
meson setup build . --prefix=/usr --libexecdir=lib -Dprofile=release
meson compile -C build
sudo meson install -C build
```

## License

GPL-3.0-or-later (see [LICENSE](LICENSE)).
