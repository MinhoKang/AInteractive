import { useState } from "react";
import { createPortal } from "react-dom";
import { createRoot } from "react-dom/client";
import "./style.css";

const groups = [
  "허브",
  "다육이",
  "야생화",
  "텃밭",
  "난초",
  "수목",
  "이끼",
  "분재",
];
const rooms = groups.flatMap((group) =>
  ["아침", "저녁"].map((time) => group + " " + time + " 모임"),
);

type Topic = "메시지 전달" | "초대장 전달";

function SendDialog({ topic, close }: { topic: Topic; close: () => void }) {
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState<string[]>([]);
  const [submitting, setSubmitting] = useState(false);
  const visible = rooms.filter((room) => room.includes(query.trim()));
  const placeholderColor = "#626978";
  const disabled = submitting || selected.length === 0;

  function send() {
    setSubmitting(true);
    window.setTimeout(close, 1600);
  }

  return createPortal(
    <div
      className="shade"
      onKeyDown={(event) => {
        if (event.key === "Escape" && !submitting) close();
      }}
    >
      <section
        role="dialog"
        aria-modal="true"
        aria-labelledby="topic"
        data-ai-context={topic}
        data-ai-component="SendDialog"
      >
        <h2 id="topic">{topic}</h2>
        <input
          autoFocus
          type="search"
          aria-label="검색"
          data-ai-label="검색"
          data-ai-component="RoomSearch"
          placeholder="채팅방 이름 검색"
          style={{ "--placeholder": placeholderColor } as React.CSSProperties}
          value={query}
          onChange={(event) => setQuery(event.target.value)}
        />
        <div className="rooms">
          {visible.map((room) => (
            <label key={room}>
              <input
                type="checkbox"
                disabled={submitting}
                checked={selected.includes(room)}
                onChange={(event) =>
                  setSelected(
                    event.target.checked
                      ? [...selected, room]
                      : selected.filter((item) => item !== room),
                  )
                }
              />
              {room}
            </label>
          ))}
          {!visible.length && <p>검색 결과가 없습니다.</p>}
        </div>
        <footer>
          <span role="status">
            {submitting ? "전송 중…" : selected.length + "개 선택"}
          </span>
          <button className="quiet" disabled={submitting} onClick={close}>
            닫기
          </button>
          <button
            data-ai-label="보내기"
            data-ai-component="SendButton"
            aria-busy={submitting}
            disabled={disabled}
            onClick={send}
          >
            보내기
          </button>
        </footer>
      </section>
    </div>,
    document.body,
  );
}

function App() {
  const [topic, setTopic] = useState<Topic | null>(null);
  const loggedIn = sessionStorage.getItem("demo") === "yes";
  const archive = location.pathname === "/archive";
  return (
    <>
      <main
        inert={!!topic}
        data-ai-component="ClubHome"
        data-ai-context="초록 정원"
      >
        <header>
          <strong>✳ 초록 정원</strong>
          {loggedIn && (
            <a href={archive ? "/home" : "/archive"}>
              {archive ? "홈으로" : "보관함"}
            </a>
          )}
        </header>
        <article>
          <small>정원 모임 · 봄 소식</small>
          <h1>{archive ? "보관함" : "창가에 찾아온 봄"}</h1>
          <p>작은 화분에서 첫 잎이 돋은 순간을 나눠요.</p>
          {loggedIn ? (
            <div className="actions">
              <button onClick={() => setTopic("메시지 전달")}>
                메시지 전달
              </button>
              <button className="quiet" onClick={() => setTopic("초대장 전달")}>
                초대장 전달
              </button>
            </div>
          ) : (
            <button
              onClick={() => {
                sessionStorage.setItem("demo", "yes");
                location.assign("/home");
              }}
            >
              데모 로그인
            </button>
          )}
        </article>
        {loggedIn && (
          <>
            <h2>{archive ? "저장한 모임" : "모임 목록"}</h2>
            {rooms
              .filter((_, index) => !archive || index % 2 === 0)
              .map((room) => (
                <div className="row" key={room}>
                  {room}
                  <small>{room.includes("아침") ? "09:00" : "19:00"}</small>
                </div>
              ))}
          </>
        )}
      </main>
      {topic && <SendDialog topic={topic} close={() => setTopic(null)} />}
    </>
  );
}

createRoot(document.getElementById("root")!).render(<App />);
