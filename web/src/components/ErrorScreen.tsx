import { Component, type ReactNode } from "react"

/** If a screen breaks, says so with a way on, instead of leaving an empty page. */
export class ErrorScreen extends Component<{ children: ReactNode }, { broken: boolean }> {
  state = { broken: false }
  static getDerivedStateFromError() {
    return { broken: true }
  }
  render() {
    if (!this.state.broken) return this.props.children
    return (
      <div className="main">
        <section className="card" role="alert">
          <h2>Something went wrong on this screen</h2>
          <p className="muted">Your data is safe. Anything you just saved is kept.</p>
          <button className="btn-accent" onClick={() => location.reload()}>
            Reload
          </button>
        </section>
      </div>
    )
  }
}
