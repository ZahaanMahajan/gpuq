FROM nvidia/cuda:12.4.1-cudnn-runtime-ubuntu22.04
ENV DEBIAN_FRONTEND=noninteractive PYTHONUNBUFFERED=1 PIP_NO_CACHE_DIR=1 HF_HOME=/models \
    PYTHONPATH=/app/src
RUN apt-get update && apt-get install -y --no-install-recommends python3 python3-pip python3-venv \
    ffmpeg && rm -rf /var/lib/apt/lists/*
RUN useradd -m -u 1000 worker && mkdir -p /models /data && chown worker /models /data
WORKDIR /app
COPY requirements.txt ./
RUN pip3 install -r requirements.txt
COPY src ./src
USER worker
CMD ["python3", "-m", "gpuq_worker.main"]
