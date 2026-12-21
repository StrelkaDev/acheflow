"use strict";
const ru = navigator.language.toLowerCase().startsWith("ru");
const t = (en, russian) => ru ? russian : en;
const element = id => document.getElementById(id);
const show = (id, value) => { element(id).textContent = value; };
const id = location.hash.slice(1);
document.documentElement.lang = ru ? "ru" : "en";
show("title", t("Confirm desktop sign-in", "Подтвердите вход в Desktop"));
show("profileLabel", t("Profile", "Профиль"));
show("nameLabel", t("New device", "Новое устройство"));
show("codeLabel", t("Verification code", "Код для сверки"));
show("warning", t(
    "The new device will have this profile and all this browser’s permissions, including device management. Approve only if you started sign-in and the code matches your desktop.",
    "Новое устройство получит этот профиль и все права браузера, включая управление устройствами. Разрешайте вход, только если сами начали его и код совпадает с кодом в Desktop."
));
show("allow", t("Allow sign-in", "Разрешить вход"));
show("decline", t("Decline", "Отклонить"));
async function review(decision, device_id) {
    element("review").hidden = true;
    show("status", t("Checking request…", "Проверка запроса…"));
    try {
        if (!/^[a-f0-9]{32}$/.test(id)) throw new Error();
        const response = await fetch("./api/access/browser-login/review", {
            method: "POST", credentials: "same-origin", redirect: "error", cache: "no-store",
            headers: {"content-type": "application/json", "x-acheflow-request": "1"},
            body: JSON.stringify({id, decision, device_id})
        });
        if (response.status === 401 || response.status === 403) {
            show("status", t("Sign in to this coordinator in another tab with Manage device access permission, then reload this page.",
                "Войдите на этот координатор в другой вкладке с правом управления устройствами и обновите страницу."));
            return;
        }
        if (!response.ok) throw new Error();
        if (decision !== undefined) {
            show("status", decision ? t("Approved. Return to Desktop.", "Вход разрешён. Вернитесь в Desktop.") :
                t("Sign-in declined.", "Запрос отклонён."));
            return;
        }
        const data = await response.json();
        show("profile", data.profile);
        show("name", data.name);
        show("code", id.slice(0, 8).toUpperCase());
        show("status", location.host);
        element("decline").onclick = () => review(false, data.device_id);
        element("allow").onclick = () => review(true, data.device_id);
        element("review").hidden = false;
    } catch {
        show("status", t("Request unavailable or expired. Restart sign-in in Desktop.",
            "Запрос недоступен или истёк. Начните вход заново в Desktop."));
    }
}
review();
