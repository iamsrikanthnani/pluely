import { Link } from "react-router-dom";
import { PageLayout } from "@/layouts";

const links = [
  { to: "/ai-speech", title: "AI & Speech", text: "Choose and tune the AI that answers and the speech engine that listens." },
  { to: "/audio", title: "Audio", text: "Choose your microphone and system-audio devices." },
  { to: "/responses", title: "Responses", text: "Response length, language and AI provider options." },
  { to: "/settings", title: "Settings", text: "Theme, autostart and window behaviour." },
];

const Dashboard = () => {
  return (
    <PageLayout
      title="Dashboard"
      description="Everything runs with your own providers or fully offline with local models."
    >
      <div className="grid gap-3 sm:grid-cols-2">
        {links.map((l) => (
          <Link key={l.to} to={l.to} className="rounded-lg border p-4 transition-colors hover:bg-muted/50">
            <h3 className="text-sm font-semibold">{l.title}</h3>
            <p className="text-xs text-muted-foreground">{l.text}</p>
          </Link>
        ))}
      </div>
    </PageLayout>
  );
};

export default Dashboard;
