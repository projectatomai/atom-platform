"""Glimmer Desktop prototype. Python/Tk; no sign-in or private data."""
import os
import queue
import sys
import threading
from library import cache_path, matching, read_cached, read_remote, save_public

def main(kiosk: bool = False) -> None:
    import tkinter as tk
    from tkinter import ttk
    from tkinter.scrolledtext import ScrolledText

    window = tk.Tk()
    window.title("Glimmer Library")
    window.minsize(600, 440)
    if kiosk:
        # Booted straight into Glimmer: no window manager, so fill the screen ourselves.
        window.geometry(f"{window.winfo_screenwidth()}x{window.winfo_screenheight()}+0+0")
    window.columnconfigure(0, weight=1)
    window.rowconfigure(2, weight=1)
    toolbar = ttk.Frame(window, padding=12)
    toolbar.grid(row=0, column=0, sticky="ew")
    toolbar.columnconfigure(1, weight=1)
    query = tk.StringVar()
    search_label = ttk.Label(toolbar, text="Search guides:")
    search_label.grid(row=0, column=0, padx=(0,8), sticky="w")
    entry = ttk.Entry(toolbar, textvariable=query)
    entry.grid(row=0, column=1, sticky="ew")
    refresh = ttk.Button(toolbar, text="Refresh")
    refresh.grid(row=0, column=2, padx=(8,0))
    build = os.environ.get("GLIMMER_BUILD") if kiosk else None
    if build:
        ttk.Label(toolbar, text=f"Build {build}").grid(row=0, column=3, padx=(12,0))
    status = tk.StringVar(value="No offline copy yet.")
    ttk.Label(window, textvariable=status, padding=(12, 0, 12, 8)).grid(row=1, column=0, sticky="w")
    split = ttk.Panedwindow(window, orient=tk.HORIZONTAL)
    split.grid(row=2, column=0, sticky="nsew", padx=12, pady=(0,12))
    left = ttk.Frame(split)
    left.columnconfigure(0, weight=1)
    left.rowconfigure(0, weight=1)
    results = tk.Listbox(left, width=29, exportselection=False)
    results.grid(row=0, column=0, sticky="nsew")
    bar = ttk.Scrollbar(left, orient=tk.VERTICAL, command=results.yview)
    bar.grid(row=0, column=1, sticky="ns")
    results.configure(yscrollcommand=bar.set)
    text = ScrolledText(split, wrap=tk.WORD, takefocus=True, padx=10, pady=9)
    split.add(left, weight=1)
    split.add(text, weight=2)
    articles, visible = [], []
    response = queue.Queue()
    path = cache_path()

    def show(value):
        text.configure(state="normal")
        text.delete("1.0", "end")
        text.insert("1.0", value)
        text.configure(state="disabled")

    def selected(event=None):
        index = results.curselection()
        if index:
            article = visible[index[0]]
            show(f"{article.title}\n\n{article.body}")

    def render(*_):
        nonlocal visible
        visible = matching(articles, query.get())
        results.delete(0, "end")
        for article in visible:
            results.insert("end", article.title)
        if visible:
            results.selection_set(0)
            selected()
        else:
            show("No matching guides." if articles else "Click Refresh to load public guides, then read them offline.")

    def load():
        refresh.configure(state="disabled")
        status.set("Refreshing public guides…")
        def worker():
            try:
                latest = read_remote()
            except (OSError, ValueError):
                response.put((None, "Couldn’t refresh. Showing saved guides." if articles else "Couldn’t reach Glimmer. Try Refresh again."))
                return
            try:
                save_public(latest, path)
                message = "Public guides refreshed and saved for offline reading."
            except (OSError, ValueError):
                message = "Public guides refreshed. Offline copy could not be saved."
            response.put((latest, message))
        threading.Thread(target=worker, daemon=True).start()
        window.after(100, check)

    def check():
        nonlocal articles
        try:
            latest, message = response.get_nowait()
        except queue.Empty:
            window.after(100, check)
            return
        if latest is not None:
            articles = latest
            render()
        refresh.configure(state="normal")
        status.set(message)

    refresh.configure(command=load)
    results.bind("<<ListboxSelect>>", selected)
    entry.bind("<Return>", lambda event: results.focus_set())
    query.trace_add("write", render)
    window.bind("<Control-r>", lambda event: load() if not refresh.instate(["disabled"]) else None)
    try:
        articles = read_cached(path)
        status.set("Showing the last saved public guides.")
    except (OSError, ValueError):
        pass
    render()
    entry.focus_set()
    if kiosk:
        window.after(500, lambda: (window.focus_force(), entry.focus_set(), mark_ready()))
    window.mainloop()

def mark_ready() -> None:
    """Tell the boot health check the window is on screen (kiosk boot only)."""
    target = os.environ.get("GLIMMER_READY_FILE")
    if target:
        with open(target, "w", encoding="utf-8") as file:
            file.write("ready\n")

if __name__ == "__main__":
    if sys.argv[1:2] == ["--media"]:
        from media_server import main as serve_media
        serve_media(sys.argv[2:])
    else:
        main(kiosk=sys.argv[1:2] == ["--kiosk"])
