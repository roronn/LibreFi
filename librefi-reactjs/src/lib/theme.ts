export function toggleTheme() {
    const theme = window.localStorage.getItem("theme") || "light";
    const nextTheme = theme === "light" ? "dark" : "light";
    document.documentElement.classList = nextTheme;
    window.localStorage.setItem("theme", nextTheme);
}
